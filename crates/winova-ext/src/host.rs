//! Independent-process extension supervisor with Win32 Job Object isolation,
//! Named Pipe JSON IPC, shared-memory BGRA8 frame ingestion, Batch 1 broker
//! (`island.push`, `storage.kv`, `clipboard.*`, `theme.read`, `system.info`,
//! `notify`, `usage.report`), and crash circuit breaking (`docs/extensions.md`).

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::windows::{io::FromRawHandle, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
        },
    },
    core::PCWSTR,
};
use winova_island_ipc::{IslandEvent, ToastKind};

use crate::{
    manifest::{ABI_VERSION, Manifest, SurfaceKind},
    protocol::{ExtMessage, HostMessage, ScreenSize, SurfaceInitInfo, read_frame, write_frame},
    registry::InstalledExtension,
    shm::ShmSurface,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CRASH_WINDOW: Duration = Duration::from_secs(600);
const MAX_CRASHES_IN_WINDOW: usize = 3;
const WINOVA_ACCENT_HEX: &str = "#00B8D9";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtState {
    Starting,
    Running,
    Error(String),
    Disabled(String),
}

#[derive(Debug, Clone)]
pub struct FrameSnapshot {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

struct SharedState {
    state: ExtState,
    theme: String,
    frames: HashMap<String, FrameSnapshot>,
    last_error: Option<String>,
    crashes: Vec<Instant>,
}

pub struct ExtensionHost {
    ext: InstalledExtension,
    dpi: f32,
    /// Current run's stop flag + supervisor handle; replaced on every restart so
    /// a cancelled supervisor never observes a later run's `stop = false`.
    run_ctl: Arc<Mutex<Option<(Arc<AtomicBool>, thread::JoinHandle<()>)>>>,
    shared: Arc<Mutex<SharedState>>,
    tx: Arc<Mutex<Option<Sender<HostMessage>>>>,
    seq_counter: Arc<AtomicU64>,
}

impl ExtensionHost {
    pub fn spawn(ext: InstalledExtension, dpi: f32, dark: bool) -> Self {
        let theme = if dark { "dark" } else { "light" }.to_owned();
        let shared = Arc::new(Mutex::new(SharedState {
            state: ExtState::Starting,
            theme,
            frames: HashMap::new(),
            last_error: None,
            crashes: Vec::new(),
        }));
        let tx = Arc::new(Mutex::new(None));
        let seq_counter = Arc::new(AtomicU64::new(0));

        let host = Self {
            ext,
            dpi,
            run_ctl: Arc::new(Mutex::new(None)),
            shared,
            tx,
            seq_counter,
        };
        host.start_supervisor();
        host
    }

    pub fn manifest(&self) -> &Manifest {
        &self.ext.manifest
    }

    pub fn state(&self) -> ExtState {
        self.shared
            .lock()
            .map(|s| s.state.clone())
            .unwrap_or_else(|_| ExtState::Error("状态锁异常".to_owned()))
    }

    pub fn frame_version(&self) -> u64 {
        self.seq_counter.load(Ordering::Acquire)
    }

    pub fn latest_frame(&self, surface_id: &str) -> Option<FrameSnapshot> {
        self.shared.lock().ok()?.frames.get(surface_id).cloned()
    }

    pub fn send_input(&self, surface: &str, x: f32, y: f32, button: &str, kind: &str) {
        self.send_input_ext(surface, x, y, button, kind, None, None);
    }

    pub fn send_input_ext(
        &self,
        surface: &str,
        x: f32,
        y: f32,
        button: &str,
        kind: &str,
        delta_y: Option<f32>,
        files: Option<Vec<String>>,
    ) {
        self.send(HostMessage::Input {
            surface: surface.to_owned(),
            x,
            y,
            button: button.to_owned(),
            kind: kind.to_owned(),
            delta_y,
            files,
        });
    }

    pub fn send_command(&self, name: &str, args: &str) {
        self.send(HostMessage::Command {
            name: name.to_owned(),
            args: args.to_owned(),
        });
    }

    pub fn send_hotkey(&self, id: &str) {
        self.send(HostMessage::Hotkey { id: id.to_owned() });
    }

    pub fn send_event(&self, topic: &str, data: Value) {
        self.send(HostMessage::Event {
            topic: topic.to_owned(),
            data,
        });
    }

    pub fn set_theme(&self, dark: bool) {
        let theme = if dark { "dark" } else { "light" };
        if let Ok(mut s) = self.shared.lock() {
            if s.theme == theme {
                return;
            }
            s.theme = theme.to_owned();
        }
        self.send_event(
            "theme.changed",
            json!({ "theme": theme, "accent": WINOVA_ACCENT_HEX }),
        );
    }

    pub fn retry(&self) {
        self.stop_current_run();
        if let Ok(mut s) = self.shared.lock() {
            s.crashes.clear();
            s.last_error = None;
            s.state = ExtState::Starting;
        }
        self.start_supervisor();
    }

    /// In-place hot restart keeping the same `Arc<ExtensionHost>` alive so all
    /// widget cards already holding it switch to the new process transparently.
    pub fn restart(&self) {
        self.retry();
    }

    pub fn shutdown(&self) {
        if let Ok(slot) = self.run_ctl.lock()
            && let Some((stop, _)) = slot.as_ref()
        {
            stop.store(true, Ordering::Release);
        }
        self.send(HostMessage::Shutdown {});
    }

    fn send(&self, msg: HostMessage) {
        if let Ok(slot) = self.tx.lock()
            && let Some(ref sender) = *slot
        {
            let _ = sender.send(msg);
        }
    }

    fn stop_current_run(&self) {
        self.send(HostMessage::Shutdown {});
        let taken = self.run_ctl.lock().ok().and_then(|mut slot| slot.take());
        if let Some((stop, handle)) = taken {
            stop.store(true, Ordering::Release);
            // Bounded grace window so the child exits and closes its pipe end
            // before a new supervisor run creates a fresh pipe.
            for _ in 0..30 {
                if handle.is_finished() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        if let Ok(mut tx) = self.tx.lock() {
            *tx = None;
        }
    }

    fn start_supervisor(&self) {
        let ext = self.ext.clone();
        let dpi = self.dpi;
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&self.shared);
        let tx_slot = Arc::clone(&self.tx);
        let seq_counter = Arc::clone(&self.seq_counter);

        let stop_for_thread = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let backoffs = [1u64, 4, 16];
            loop {
                if stop_for_thread.load(Ordering::Acquire) {
                    return;
                }
                let run_res = run_once(&ext, dpi, &stop_for_thread, &shared, &tx_slot, &seq_counter);
                if let Ok(mut slot) = tx_slot.lock() {
                    *slot = None;
                }
                if stop_for_thread.load(Ordering::Acquire) {
                    return;
                }
                let err_msg = match run_res {
                    Ok(()) => "扩展进程已退出".to_owned(),
                    Err(e) => format!("{e:#}"),
                };
                append_log(&ext.log_path, "host", &err_msg);

                let now = Instant::now();
                let (disabled, wait_secs) = {
                    let Ok(mut s) = shared.lock() else {
                        return;
                    };
                    s.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
                    s.crashes.push(now);
                    s.last_error = Some(err_msg.clone());
                    if s.crashes.len() >= MAX_CRASHES_IN_WINDOW {
                        s.state = ExtState::Disabled(format!(
                            "10 分钟内异常 {} 次，已自动停用：{}",
                            MAX_CRASHES_IN_WINDOW, err_msg
                        ));
                        (true, 0)
                    } else {
                        let idx = (s.crashes.len().saturating_sub(1)).min(backoffs.len() - 1);
                        let secs = backoffs[idx];
                        s.state = ExtState::Error(format!("{err_msg}（{secs}s 后重试）"));
                        (false, secs)
                    }
                };
                if disabled {
                    return;
                }
                for _ in 0..(wait_secs * 10) {
                    if stop_for_thread.load(Ordering::Acquire) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        if let Ok(mut slot) = self.run_ctl.lock() {
            *slot = Some((stop, handle));
        }
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_once(
    ext: &InstalledExtension,
    dpi: f32,
    stop: &Arc<AtomicBool>,
    shared: &Arc<Mutex<SharedState>>,
    tx_slot: &Arc<Mutex<Option<Sender<HostMessage>>>>,
    seq_counter: &Arc<AtomicU64>,
) -> Result<()> {
    let _ = fs::create_dir_all(&ext.data_dir);
    if let Some(parent) = ext.log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let nonce = next_nonce();
    let pipe_name = format!(r"\\.\pipe\winova-ext-{nonce}");
    let pipe_handle = create_pipe(&pipe_name)?;

    // Allocate shared memory for every rendered surface (widget / panel / overlay).
    let mut shms: HashMap<String, ShmSurface> = HashMap::new();
    let mut surface_inits = Vec::new();
    for surf in &ext.manifest.surfaces {
        if matches!(
            surf.kind,
            SurfaceKind::Widget | SurfaceKind::Panel | SurfaceKind::Overlay
        ) {
            let w = surf.size.w.clamp(64, 1024);
            let h = surf.size.h.clamp(64, 1024);
            let pw = ((w as f32) * dpi).round().max(64.0) as u32;
            let ph = ((h as f32) * dpi).round().max(64.0) as u32;
            let shm_name = format!("Local\\WinovaExtShm-{nonce}-{}", surf.id);
            let shm = ShmSurface::create(shm_name.clone(), pw, ph)?;
            surface_inits.push(SurfaceInitInfo {
                id: surf.id.clone(),
                shm_name,
                w,
                h,
                pixel_w: pw,
                pixel_h: ph,
            });
            shms.insert(surf.id.clone(), shm);
        }
    }

    let job = create_job(&ext.manifest)?;
    let mut child = spawn_entry(ext, &pipe_name)?;
    assign_job(job.0, child.id())?;
    if let Some(stderr) = child.stderr.take() {
        let log_path = ext.log_path.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !line.trim().is_empty() {
                    append_log(&log_path, "stderr", &line);
                }
            }
        });
    }
    append_log(
        &ext.log_path,
        "host",
        &format!("spawned pid={} entry={}", child.id(), ext.entry_path.display()),
    );

    let connect_done = Arc::new(AtomicBool::new(false));
    let connect_done_watch = Arc::clone(&connect_done);
    let pipe_name_watch = pipe_name.clone();
    thread::spawn(move || {
        thread::sleep(HANDSHAKE_TIMEOUT);
        if !connect_done_watch.load(Ordering::Acquire) {
            let _ = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&pipe_name_watch);
        }
    });

    // SAFETY: `pipe_handle` is a newly created named pipe server handle.
    let connected = unsafe { ConnectNamedPipe(pipe_handle, None) };
    connect_done.store(true, Ordering::Release);
    if connected.is_err() {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(535) {
            let _ = child.kill();
            unsafe {
                let _ = CloseHandle(pipe_handle);
            }
            bail!("扩展未在 10 秒内连接 IPC 管道：{err}");
        }
    }

    let mut writer_file = unsafe { fs::File::from_raw_handle(pipe_handle.0) };
    let mut reader_file = writer_file
        .try_clone()
        .context("无法复制扩展管道句柄")?;

    let theme_now = shared
        .lock()
        .map(|s| s.theme.clone())
        .unwrap_or_else(|_| "dark".to_owned());

    write_frame(
        &mut writer_file,
        &HostMessage::Init {
            abi: ABI_VERSION,
            manifest: ext.manifest.clone(),
            data_dir: ext.data_dir.to_string_lossy().into_owned(),
            screen: ScreenSize { w: 1920, h: 1080 },
            dpi,
            theme: theme_now,
            accent: WINOVA_ACCENT_HEX.to_owned(),
            surfaces: surface_inits,
        },
    )
    .context("发送 init 帧失败")?;

    match read_frame(&mut reader_file) {
        Ok(ExtMessage::Ready { .. }) => {
            if let Ok(mut s) = shared.lock() {
                s.state = ExtState::Running;
            }
            append_log(&ext.log_path, "host", "handshake ready");
        }
        Ok(ExtMessage::Error { code, msg }) => {
            let _ = child.kill();
            bail!("扩展初始化错误 ({code}): {msg}");
        }
        Ok(other) => {
            let _ = child.kill();
            bail!("握手协议错误：预期 ready，收到 {other:?}");
        }
        Err(e) => {
            let _ = child.kill();
            bail!("等待扩展 ready 失败：{e}");
        }
    }

    let (tx, rx) = mpsc::channel::<HostMessage>();
    if let Ok(mut slot) = tx_slot.lock() {
        *slot = Some(tx.clone());
    }
    let stop_writer = Arc::clone(stop);
    thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            let is_shutdown = matches!(msg, HostMessage::Shutdown {});
            if write_frame(&mut writer_file, &msg).is_err() || is_shutdown {
                break;
            }
            if stop_writer.load(Ordering::Acquire) {
                break;
            }
        }
    });

    let stop_tick = Arc::clone(stop);
    let tx_tick = tx.clone();
    thread::spawn(move || {
        while !stop_tick.load(Ordering::Acquire) {
            thread::sleep(Duration::from_secs(1));
            if stop_tick.load(Ordering::Acquire) {
                break;
            }
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            if tx_tick.send(HostMessage::Tick { now_ms }).is_err() {
                break;
            }
        }
    });

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        match read_frame(&mut reader_file) {
            Ok(ExtMessage::Frame { surface, seq }) => {
                if let Some(shm) = shms.get(&surface)
                    && let Some((w, h, bgra)) = shm.read_bgra()
                {
                    if let Ok(mut s) = shared.lock() {
                        s.frames.insert(
                            surface,
                            FrameSnapshot {
                                seq,
                                width: w,
                                height: h,
                                bgra,
                            },
                        );
                    }
                    seq_counter.fetch_add(1, Ordering::Release);
                }
            }
            Ok(ExtMessage::Log { level, msg }) => {
                append_log(&ext.log_path, &level, &msg);
            }
            Ok(ExtMessage::Error { code, msg }) => {
                append_log(&ext.log_path, "error", &format!("[{code}] {msg}"));
                if let Ok(mut s) = shared.lock() {
                    s.last_error = Some(msg);
                }
            }
            Ok(ExtMessage::Pong { .. }) | Ok(ExtMessage::Ready { .. }) => {}
            Ok(ExtMessage::CommandResult { ok, message }) => {
                append_log(
                    &ext.log_path,
                    if ok { "cmd" } else { "error" },
                    &message,
                );
            }
            Ok(ExtMessage::Request {
                id,
                req_method,
                params,
            }) => {
                let (ok, result) = handle_broker_request(ext, shared, &req_method, &params);
                append_log(
                    &ext.log_path,
                    "req",
                    &format!("id={id} req={req_method} ok={ok}"),
                );
                let _ = tx.send(HostMessage::Response { id, ok, result });
            }
            Err(_) => break,
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}

/// Executes Batch 1 broker requests with strict manifest permission checks
/// (`docs/extensions.md` §8).
fn handle_broker_request(
    ext: &InstalledExtension,
    shared: &Arc<Mutex<SharedState>>,
    method: &str,
    params: &Value,
) -> (bool, Value) {
    match method {
        "theme.read" => {
            let theme = shared
                .lock()
                .map(|s| s.theme.clone())
                .unwrap_or_else(|_| "dark".to_owned());
            (true, json!({ "theme": theme, "accent": WINOVA_ACCENT_HEX }))
        }
        "storage.kv" => handle_storage_kv(&ext.data_dir, params),
        "island.push" => {
            if !ext.manifest.has_surface_kind(SurfaceKind::Island) {
                return (
                    false,
                    json!({ "error": "未在 manifest.surfaces 中声明 island 表面" }),
                );
            }
            let kind_str = params
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("toast");
            let title = params
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(ext.manifest.name.as_str())
                .to_owned();
            let subtitle = params
                .get("subtitle")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();

            let event = match kind_str {
                "progress" => {
                    let pid = params
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("ext:{}", ext.manifest.id));
                    let fraction = params
                        .get("fraction")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(-1.0) as f32;
                    let done = params
                        .get("done")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    IslandEvent::Progress {
                        id: pid,
                        kind: ToastKind::Info,
                        title,
                        subtitle,
                        fraction,
                        done,
                        artifact_path: None,
                    }
                }
                "clear" => IslandEvent::Clear {
                    id: params
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .or_else(|| Some(format!("ext:{}", ext.manifest.id))),
                },
                _ => {
                    let duration_ms = params
                        .get("duration_ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(2800)
                        .clamp(800, 10_000) as u32;
                    IslandEvent::Toast {
                        kind: ToastKind::Info,
                        title,
                        subtitle,
                        duration_ms,
                    }
                }
            };
            let _ = winova_island_ipc::send_event(&event);
            (true, json!({ "pushed": true }))
        }
        "notify" => {
            let title = params
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let body = params
                .get("body")
                .or_else(|| params.get("subtitle"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let labeled_title = if title.is_empty() {
                ext.manifest.name.clone()
            } else {
                format!("{} · {title}", ext.manifest.name)
            };
            let _ = winova_island_ipc::send_event(&IslandEvent::Toast {
                kind: ToastKind::Info,
                title: labeled_title,
                subtitle: body.to_owned(),
                duration_ms: 3200,
            });
            (true, json!({ "notified": true }))
        }
        "clipboard.read" => {
            if !ext.manifest.has_permission("clipboard.read") {
                return (false, json!({ "error": "缺少 clipboard.read 权限" }));
            }
            let text = winova_island_ipc::read_clipboard_text().unwrap_or_default();
            (true, json!({ "text": text }))
        }
        "clipboard.write" => {
            if !ext.manifest.has_permission("clipboard.write") {
                return (false, json!({ "error": "缺少 clipboard.write 权限" }));
            }
            let Some(text) = params.get("text").and_then(|v| v.as_str()) else {
                return (false, json!({ "error": "缺少 params.text" }));
            };
            let sensitive = params
                .get("sensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match winova_island_ipc::copy_text_to_clipboard(text, sensitive) {
                Ok(()) => (true, json!({ "written": true })),
                Err(e) => (false, json!({ "error": e.to_string() })),
            }
        }
        "system.info" => {
            if !ext.manifest.has_permission("system.info") {
                return (false, json!({ "error": "缺少 system.info 权限" }));
            }
            let mut sps = SYSTEM_POWER_STATUS::default();
            // SAFETY: Out-parameter is a valid POD struct.
            let ok_power = unsafe { GetSystemPowerStatus(&mut sps) }.is_ok();
            let battery_percent = if ok_power && sps.BatteryLifePercent <= 100 {
                Some(sps.BatteryLifePercent)
            } else {
                None
            };
            let ac_online = ok_power && sps.ACLineStatus == 1;
            let theme = shared
                .lock()
                .map(|s| s.theme.clone())
                .unwrap_or_else(|_| "dark".to_owned());
            (
                true,
                json!({
                    "battery_percent": battery_percent,
                    "ac_online": ac_online,
                    "theme": theme,
                    "accent": WINOVA_ACCENT_HEX,
                }),
            )
        }
        "usage.report" => (true, json!({ "recorded": true })),
        other => (
            false,
            json!({ "error": format!("未支持或尚未启用的 broker 方法：{other}") }),
        ),
    }
}

fn handle_storage_kv(data_dir: &Path, params: &Value) -> (bool, Value) {
    let kv_path = data_dir.join("kv.json");
    let mut map: Map<String, Value> = fs::read_to_string(&kv_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let op = params.get("op").and_then(|v| v.as_str()).unwrap_or("get");
    match op {
        "get" => {
            let Some(key) = params.get("key").and_then(|v| v.as_str()) else {
                return (false, json!({ "error": "缺少 key" }));
            };
            let value = map.get(key).cloned().unwrap_or(Value::Null);
            (true, json!({ "value": value }))
        }
        "set" => {
            let Some(key) = params.get("key").and_then(|v| v.as_str()) else {
                return (false, json!({ "error": "缺少 key" }));
            };
            let val = params.get("value").cloned().unwrap_or(Value::Null);
            map.insert(key.to_owned(), val);
            let _ = fs::create_dir_all(data_dir);
            match serde_json::to_string_pretty(&map)
                .map_err(|e| e.to_string())
                .and_then(|s| fs::write(&kv_path, s).map_err(|e| e.to_string()))
            {
                Ok(()) => (true, json!({ "saved": true })),
                Err(e) => (false, json!({ "error": e })),
            }
        }
        "delete" => {
            let Some(key) = params.get("key").and_then(|v| v.as_str()) else {
                return (false, json!({ "error": "缺少 key" }));
            };
            let existed = map.remove(key).is_some();
            if let Ok(s) = serde_json::to_string_pretty(&map) {
                let _ = fs::write(&kv_path, s);
            }
            (true, json!({ "deleted": existed }))
        }
        "list" => (true, json!({ "data": Value::Object(map) })),
        _ => (false, json!({ "error": format!("未知 storage.kv op: {op}") })),
    }
}

struct JobGuard(HANDLE);

impl Drop for JobGuard {
    fn drop(&mut self) {
        // SAFETY: Valid Job handle created by `CreateJobObjectW`.
        unsafe {
            let _ = TerminateJobObject(self.0, 0);
            let _ = CloseHandle(self.0);
        }
    }
}

fn create_job(manifest: &Manifest) -> Result<JobGuard> {
    // SAFETY: Anonymous Job Object.
    let job = unsafe { CreateJobObjectW(None, None)? };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if manifest.resources.memory_mb > 0 {
        flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = (manifest.resources.memory_mb as usize) * 1024 * 1024;
    }
    if !manifest.has_permission("spawn") {
        flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = 4;
    }
    info.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: `info` matches `JobObjectExtendedLimitInformation`.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;
    }
    Ok(JobGuard(job))
}

fn assign_job(job: HANDLE, pid: u32) -> Result<()> {
    // SAFETY: Open child process we just spawned to attach it to our Job Object.
    unsafe {
        let proc_h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)?;
        let res = AssignProcessToJobObject(job, proc_h);
        let _ = CloseHandle(proc_h);
        res?;
    }
    Ok(())
}

fn create_pipe(name: &str) -> Result<HANDLE> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Valid NUL-terminated pipe name.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            65536,
            65536,
            0,
            None,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        bail!("CreateNamedPipeW 失败: {}", std::io::Error::last_os_error());
    }
    Ok(handle)
}

fn spawn_entry(ext: &InstalledExtension, pipe_name: &str) -> Result<Child> {
    let entry = &ext.entry_path;
    let ext_lower = entry
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut cmd = match ext_lower.as_str() {
        "py" => {
            let mut c = Command::new("python");
            c.arg("-u").arg(entry);
            c
        }
        "js" | "mjs" => {
            let mut c = Command::new("node");
            c.arg(entry);
            c
        }
        "ps1" => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(entry);
            c
        }
        _ => Command::new(entry),
    };

    cmd.args(&ext.manifest.args)
        .current_dir(&ext.root_dir)
        .env("WINOVA_EXT_PIPE", pipe_name)
        .env("WINOVA_EXT_ID", &ext.manifest.id)
        .env("WINOVA_EXT_DATA_DIR", &ext.data_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    cmd.spawn()
        .with_context(|| format!("启动扩展入口 {} 失败", entry.display()))
}

fn next_nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}-{ts}-{n}", std::process::id())
}

fn append_log(path: &Path, level: &str, msg: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{ts}] [{level}] {msg}");
    }
}

/// Helper for `--ext-dev <dir>` live console diagnostics.
pub fn run_dev_harness(dir: &Path, shell_version: &str, seconds: u64) -> Result<()> {
    let ext = crate::registry::load_from_dir(dir, shell_version)?;
    println!(
        "Winova Extension Dev Harness\n  ID: {}\n  名称: {} v{}\n  入口: {}\n  表面: {}",
        ext.manifest.id,
        ext.manifest.name,
        ext.manifest.version,
        ext.entry_path.display(),
        ext.manifest
            .surfaces
            .iter()
            .map(|s| format!("{}({:?})", s.id, s.kind))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let host = ExtensionHost::spawn(ext.clone(), 1.0, true);
    let started = Instant::now();
    let mut last_ver = 0u64;
    let limit = if seconds == 0 {
        Duration::from_secs(u64::MAX / 2)
    } else {
        Duration::from_secs(seconds)
    };
    while started.elapsed() < limit {
        let ver = host.frame_version();
        if ver != last_ver {
            last_ver = ver;
            for surf in ext.manifest.widget_surfaces() {
                if let Some(frame) = host.latest_frame(&surf.id) {
                    println!(
                        "  [frame] surface={} seq={} {}x{} ({} bytes)",
                        surf.id,
                        frame.seq,
                        frame.width,
                        frame.height,
                        frame.bgra.len()
                    );
                }
            }
        }
        if let ExtState::Disabled(reason) = host.state() {
            println!("  [disabled] {reason}");
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    host.shutdown();
    Ok(())
}
