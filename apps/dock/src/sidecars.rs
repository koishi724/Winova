//! Lifecycle manager for on-demand companion processes owned by `winova.exe`.
//!
//! Manages `winova-drop.exe` (Phone Light-Sync). Hard guarantee:
//! `config.phone_sync.enabled == false` kills and reaps the child process so
//! there are **0 processes / 0 MB** resident. A Win32 Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` ensures a hard crash or Task Manager
//! kill of `winova.exe` never leaves an orphaned `winova-drop.exe` behind.

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use muelle_config::{BleLockConfig, BtSyncConfig, Config, ContentSearchConfig, SoundConfig};
use muelle_shell::ble_lock::BleLockWatcher;
use muelle_shell::sound::{self, SoundEvent};
use winova_island_ipc::IslandEvent;

use crate::agent_watch::AgentWatch;
use crate::island::IslandSoundCue;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct Managed {
    child: Child,
    port: u16,
    token: String,
    job: *mut c_void,
}

// SAFETY: raw HANDLE is only touched inside `DROP_CHILD` mutex on the UI thread.
unsafe impl Send for Managed {}

struct ManagedBt {
    child: Child,
    cfg: BtSyncConfig,
    job: *mut c_void,
}

// SAFETY: raw HANDLE is only touched inside `BT_CHILD` mutex.
unsafe impl Send for ManagedBt {}

struct ManagedContent {
    child: Child,
    cfg: ContentSearchConfig,
    job: *mut c_void,
}

// SAFETY: raw HANDLE is only touched inside `CONTENT_CHILD` mutex.
unsafe impl Send for ManagedContent {}

static DROP_CHILD: Mutex<Option<Managed>> = Mutex::new(None);
static BT_CHILD: Mutex<Option<ManagedBt>> = Mutex::new(None);
static BT_SYNC_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Returns true when Winova's native Bluetooth phone-sync sidecar is enabled.
#[must_use]
pub fn bt_sync_enabled() -> bool {
    BT_SYNC_ACTIVE.load(std::sync::atomic::Ordering::Acquire)
}
static CONTENT_CHILD: Mutex<Option<ManagedContent>> = Mutex::new(None);
static AGENT_WATCH: Mutex<Option<AgentWatch>> = Mutex::new(None);
static BLE_LOCK: Mutex<Option<(BleLockConfig, Arc<BleLockWatcher>)>> = Mutex::new(None);
static SOUND_CFG: OnceLock<Mutex<SoundConfig>> = OnceLock::new();
static HANDLERS_WIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[link(name = "user32")]
unsafe extern "system" {
    fn LockWorkStation() -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(
        job: *mut c_void,
        info_class: i32,
        info: *const c_void,
        size: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn CloseHandle(h: *mut c_void) -> i32;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        h_alg: *mut c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_op: u64,
    write_op: u64,
    other_op: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

#[repr(C)]
#[derive(Default)]
struct BasicLimit {
    per_process_time: i64,
    per_job_time: i64,
    limit_flags: u32,
    min_ws: usize,
    max_ws: usize,
    active_procs: u32,
    affinity: usize,
    priority: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct ExtendedLimit {
    basic: BasicLimit,
    io: IoCounters,
    process_mem: usize,
    job_mem: usize,
    peak_process_mem: usize,
    peak_job_mem: usize,
}

fn attach_kill_on_close_job(child: &Child) -> *mut c_void {
    // SAFETY: Win32 Job Object owned by `Managed`; handle closed after child exits.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return std::ptr::null_mut();
        }
        let mut info = ExtendedLimit::default();
        // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000, JobObjectExtendedLimitInformation = 9
        info.basic.limit_flags = 0x2000;
        if SetInformationJobObject(
            job,
            9,
            (&raw const info).cast(),
            std::mem::size_of::<ExtendedLimit>() as u32,
        ) == 0
        {
            let _ = CloseHandle(job);
            return std::ptr::null_mut();
        }
        use std::os::windows::io::AsRawHandle;
        let proc_handle = child.as_raw_handle() as *mut c_void;
        if AssignProcessToJobObject(job, proc_handle) == 0 {
            let _ = CloseHandle(job);
            return std::ptr::null_mut();
        }
        job
    }
}

fn stop_child_inner(slot: &mut Option<Managed>) {
    if let Some(mut m) = slot.take() {
        if !matches!(m.child.try_wait(), Ok(Some(_))) {
            let _ = m.child.kill();
            let _ = m.child.wait();
        }
        if !m.job.is_null() {
            // SAFETY: valid job handle owned by this `Managed` instance; closing
            // it after child exit also releases the kill-on-close policy.
            unsafe {
                let _ = CloseHandle(m.job);
            }
        }
    }
}

fn sidecar_exe(name: &str) -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    let p = cur.parent()?.join(name);
    if p.is_file() { Some(p) } else { None }
}

fn random_token_hex() -> String {
    let mut bytes = [0u8; 16];
    // SAFETY: stack buffer valid for 16 bytes; BCRYPT_USE_SYSTEM_PREFERRED_RNG = 2.
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), 16, 2) };
    if status != 0 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678_9abc_def0);
        bytes[..8].copy_from_slice(&nanos.to_le_bytes());
        bytes[8..].copy_from_slice(&(u64::from(std::process::id()) ^ 0xA5A5_5A5A).to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn resolve_token(config: &Config) -> String {
    let existing = config.phone_sync.token.trim();
    if !existing.is_empty() {
        return existing.to_owned();
    }
    let token = random_token_hex();
    // Persist once so the phone pairing token and child token stay stable across
    // reload_config calls. Never overwrite a token another writer just wrote.
    let path = muelle_config::default_path();
    if let Ok(Some(mut latest)) = muelle_config::load(&path) {
        if latest.phone_sync.token.trim().is_empty() {
            latest.phone_sync.token = token.clone();
            let _ = muelle_config::save(&path, &latest);
        } else {
            return latest.phone_sync.token.trim().to_owned();
        }
    }
    token
}

/// Synchronizes `winova-drop.exe`, `winova-bt.exe`, AI `AgentWatch`,
/// `BleLockWatcher`, and sound engine settings with `config`.
pub fn sync(config: &Config) {
    ensure_island_handlers();
    sync_sound(&config.sound);
    sync_drop(config);
    sync_content(&config.content_search);
    BT_SYNC_ACTIVE.store(config.bt_sync.enabled, std::sync::atomic::Ordering::Release);
    sync_bt(&config.bt_sync);
    sync_agent_watch(config.dynamic_island);
    sync_ble_lock(&config.ble_lock);
}

fn stop_bt_inner(slot: &mut Option<ManagedBt>) {
    if let Some(mut m) = slot.take() {
        if !matches!(m.child.try_wait(), Ok(Some(_))) {
            let _ = m.child.kill();
            let _ = m.child.wait();
        }
        if !m.job.is_null() {
            // SAFETY: valid job handle owned by `ManagedBt`.
            unsafe {
                let _ = CloseHandle(m.job);
            }
        }
    }
}

fn sync_bt(cfg: &BtSyncConfig) {
    let Ok(mut guard) = BT_CHILD.lock() else {
        return;
    };
    if !cfg.enabled || cfg.device_address == 0 {
        stop_bt_inner(&mut guard);
        return;
    }
    if let Some(m) = guard.as_mut() {
        let alive = matches!(m.child.try_wait(), Ok(None));
        if alive && m.cfg == *cfg {
            return;
        }
        stop_bt_inner(&mut guard);
    }

    let Some(exe) = sidecar_exe("winova-bt.exe") else {
        crate::trace::line(format_args!(
            "sidecars: winova-bt.exe 不在当前 exe 同目录，跳过启动"
        ));
        return;
    };

    let mut cmd = Command::new(&exe);
    cmd.arg("--device")
        .arg(format!("{:012X}", cfg.device_address));
    if cfg.hfp_calls {
        cmd.arg("--hfp");
    }
    if cfg.map_sms {
        cmd.arg("--map");
    }
    if cfg.pbap_contacts {
        cmd.arg("--pbap");
    }
    if cfg.ancs_notifications {
        cmd.arg("--ancs");
    }
    if cfg.sms_auto_copy {
        cmd.arg("--sms-auto-copy");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.spawn() {
        Ok(child) => {
            let job = attach_kill_on_close_job(&child);
            crate::trace::line(format_args!(
                "sidecars: 已启动 winova-bt.exe pid={} addr={:012X}",
                child.id(),
                cfg.device_address
            ));
            *guard = Some(ManagedBt {
                child,
                cfg: cfg.clone(),
                job,
            });
        }
        Err(e) => {
            crate::trace::line(format_args!("sidecars: 启动 winova-bt.exe 失败: {e}"));
        }
    }
}

fn sound_slot() -> &'static Mutex<SoundConfig> {
    SOUND_CFG.get_or_init(|| Mutex::new(SoundConfig::default()))
}

fn ensure_island_handlers() {
    if HANDLERS_WIRED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    crate::island::set_sound_handler(|cue| {
        let cfg = sound_slot()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if !cfg.enabled && !matches!(cue, IslandSoundCue::CallStop) {
            return;
        }
        match cue {
            IslandSoundCue::SmsOtp => sound::play_event(SoundEvent::SmsOtp, cfg.sms_sound, cfg.volume),
            IslandSoundCue::AiDone => sound::play_event(SoundEvent::AiDone, cfg.ai_done_sound, cfg.volume),
            IslandSoundCue::DropDone => sound::play_event(SoundEvent::DropDone, cfg.drop_sound, cfg.volume),
            IslandSoundCue::CallStart => {
                if cfg.enabled && cfg.call_ringtone != "off" {
                    let custom = if cfg.call_ringtone == "custom" {
                        cfg.custom_ringtone_path.as_str()
                    } else {
                        ""
                    };
                    sound::start_ringtone_loop(&cfg.call_ringtone, custom, cfg.volume);
                }
            }
            IslandSoundCue::CallStop => sound::stop_ringtone(),
        }
    });

    crate::island::set_cancel_lock_handler(|| {
        if let Ok(guard) = BLE_LOCK.lock()
            && let Some((_, watcher)) = guard.as_ref()
        {
            watcher.cancel_current();
        }
    });
}

fn sync_sound(cfg: &SoundConfig) {
    if let Ok(mut slot) = sound_slot().lock() {
        *slot = cfg.clone();
    }
    if !cfg.enabled || cfg.call_ringtone == "off" {
        sound::stop_ringtone();
    }
}

fn sync_agent_watch(enabled: bool) {
    let Ok(mut guard) = AGENT_WATCH.lock() else {
        return;
    };
    if !enabled {
        let _ = guard.take();
        return;
    }
    if guard.is_none() {
        *guard = Some(AgentWatch::start(|event| {
            crate::island::push_event(event);
        }));
    }
}

fn sync_ble_lock(cfg: &BleLockConfig) {
    let Ok(mut guard) = BLE_LOCK.lock() else {
        return;
    };
    if !cfg.enabled || cfg.device_address == 0 {
        let _ = guard.take();
        return;
    }
    if let Some((prev, _)) = guard.as_ref()
        && prev == cfg
    {
        return;
    }
    let _ = guard.take();
    let name = if cfg.device_name.trim().is_empty() {
        muelle_shell::ble_lock::format_ble_address(cfg.device_address)
    } else {
        cfg.device_name.clone()
    };
    match BleLockWatcher::start(
        cfg.device_address,
        name,
        cfg.rssi_threshold,
        cfg.away_seconds,
        |seconds_left, device_name| {
            crate::island::push_event(IslandEvent::LockCountdown {
                seconds_left,
                device_name: device_name.to_owned(),
            });
        },
        || {
            // SAFETY: Locks the active Windows desktop session when user walks away.
            unsafe {
                let _ = LockWorkStation();
            }
        },
    ) {
        Ok(watcher) => {
            *guard = Some((cfg.clone(), Arc::new(watcher)));
        }
        Err(err) => {
            crate::trace::line(format_args!("sidecars: BLE proximity watcher failed: {err:#}"));
        }
    }
}

fn sync_drop(config: &Config) {
    let Ok(mut guard) = DROP_CHILD.lock() else {
        return;
    };
    if !config.phone_sync.enabled {
        stop_child_inner(&mut guard);
        return;
    }

    let port = config.phone_sync.port;
    let token = resolve_token(config);

    if let Some(m) = guard.as_mut() {
        let alive = matches!(m.child.try_wait(), Ok(None));
        if alive && m.port == port && m.token == token {
            return;
        }
        stop_child_inner(&mut guard);
    }

    let Some(exe) = sidecar_exe("winova-drop.exe") else {
        crate::trace::line(format_args!(
            "sidecars: winova-drop.exe 不在当前 exe 同目录，跳过启动"
        ));
        return;
    };

    let mut cmd = Command::new(&exe);
    cmd.arg("--port")
        .arg(port.to_string())
        .arg("--token")
        .arg(&token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.spawn() {
        Ok(child) => {
            let job = attach_kill_on_close_job(&child);
            crate::trace::line(format_args!(
                "sidecars: 已启动 winova-drop.exe pid={} port={}",
                child.id(),
                port
            ));
            *guard = Some(Managed {
                child,
                port,
                token,
                job,
            });
        }
        Err(e) => {
            crate::trace::line(format_args!("sidecars: 启动 winova-drop.exe 失败: {e}"));
        }
    }
}

fn stop_content_inner(slot: &mut Option<ManagedContent>) {
    if let Some(mut m) = slot.take() {
        if !matches!(m.child.try_wait(), Ok(Some(_))) {
            let _ = m.child.kill();
            let _ = m.child.wait();
        }
        if !m.job.is_null() {
            // SAFETY: valid job handle owned by this `ManagedContent`.
            unsafe {
                let _ = CloseHandle(m.job);
            }
        }
    }
}

fn sync_content(cfg: &ContentSearchConfig) {
    let Ok(mut guard) = CONTENT_CHILD.lock() else {
        return;
    };
    if !cfg.enabled {
        stop_content_inner(&mut guard);
        return;
    }
    if let Some(m) = guard.as_mut() {
        let alive = matches!(m.child.try_wait(), Ok(None));
        if alive && m.cfg == *cfg {
            return;
        }
        stop_content_inner(&mut guard);
    }

    let Some(exe) = sidecar_exe("winova-content.exe") else {
        crate::trace::line(format_args!(
            "sidecars: winova-content.exe 不在当前 exe 同目录，跳过启动"
        ));
        return;
    };

    let mut cmd = Command::new(&exe);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.spawn() {
        Ok(child) => {
            let job = attach_kill_on_close_job(&child);
            crate::trace::line(format_args!(
                "sidecars: 已启动 winova-content.exe pid={}",
                child.id()
            ));
            *guard = Some(ManagedContent {
                child,
                cfg: cfg.clone(),
                job,
            });
        }
        Err(e) => {
            crate::trace::line(format_args!("sidecars: 启动 winova-content.exe 失败: {e}"));
        }
    }
}

/// Kills and reaps all managed on-demand child processes and watchers. Called
/// on config disable, `WM_ENDSESSION`, `WM_DESTROY` and after `app::run()` returns.
pub fn stop_all() {
    sound::stop_ringtone();
    crate::qr_popup::hide();
    if let Ok(mut guard) = BLE_LOCK.lock() {
        let _ = guard.take();
    }
    if let Ok(mut guard) = AGENT_WATCH.lock() {
        let _ = guard.take();
    }
    if let Ok(mut guard) = BT_CHILD.lock() {
        stop_bt_inner(&mut guard);
    }
    if let Ok(mut guard) = DROP_CHILD.lock() {
        stop_child_inner(&mut guard);
    }
    if let Ok(mut guard) = CONTENT_CHILD.lock() {
        stop_content_inner(&mut guard);
    }
}
