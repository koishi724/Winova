//! Apple-standard Dynamic Island (`WinovaIsland`).
//!
//! Hardware-accelerated DirectComposition obsidian pill (`#0B0D12`) anchored
//! at top-center of the primary screen with lush Apple proportions, 100%
//! monochrome vector symbols from `crate::symbols` (zero Unicode emoji),
//! second-order spring morph physics, Split Pill dual-activity mode, incoming
//! phone call card, BLE proximity auto-lock countdown, and unified AI quota.
//!
//! Motion & visual token linkage (`AGENTS.md §5 #5`):
//! - Primary tokens:
//!   - `ISLAND_BG = #0B0D12` (alpha 252)
//!   - `ISLAND_RIM = #FFFFFF24` (shimmers toward accent on state transitions)
//!   - `COMPACT_H = 32px`, `COMPACT_RADIUS = 16px` (plump pill protruding 7px
//!     below the 28px menu bar — avoids skinny horizontal strip proportions)
//!   - `EXPANDED_RADIUS = 28px` (golden-ratio ~2.2:1 cards)
//!   - `SPRING_OMEGA = 20.5 rad/s`, `SPRING_ZETA_FULL = 0.72` (organic ~4%
//!     overshoot modeled after iOS `CASpringAnimation(response: 0.36, damping: 0.72)`)
//! - Setting `dynamicIsland` (legacy alias `aiUsage`): enables/disables the
//!   entire Dynamic Island & IPC listener.
//! - Setting `effects == Effects::Lite`: disables drop shadow, rim shimmer,
//!   and animated EQ bars; raises damping to `1.0` (no overshoot).
//! - Setting `reduceMotion == true`: all springs snap immediately (0 ms).
//! - Idle cost: hidden (`SW_HIDE`) with all timers killed (0% CPU, 0 presence).
//! - Fullscreen apps: strictly silent (`crate::hud::fullscreen_app()`).

use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_shell::system::{self, primary_monitor};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionRoundedRectangleGeometry, CompositionSpriteShape, Compositor,
            ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual, VisualCollection,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
            },
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW,
                DestroyWindow, EnumWindows, GetCursorPos, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IsIconic,
                IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE,
                SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor,
                SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_APP, WM_LBUTTONUP,
                WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};
use winova_island_ipc::{
    AgentRunState, AgentTool, ApprovalReply, BtControlCommand, CallState, IslandEvent, PipeServer,
    ToastKind, copy_text_to_clipboard, send_approval_reply, send_bt_control,
};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    media::{self, Track},
    symbols as symbol,
    type_scale::{BODY, CAPTION, LABEL, STRONG},
    usage::{self, Monitor as UsageMonitor, Provider},
    window_frame,
};

// Window messages
const MEDIA_CHANGED: u32 = WM_APP + 101;
const IPC_EVENT: u32 = WM_APP + 102;
const USAGE_CHANGED: u32 = WM_APP + 103;
const FOREGROUND_CHANGED: u32 = WM_APP + 104;
const CONFIG_SYNC: u32 = WM_APP + 105;
const DISMISS_EXPANDED: u32 = WM_APP + 106;
const BT_PROMPT_SHOW: u32 = WM_APP + 107;

static PENDING_BT_PROMPT: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Displays a brief interactive Dynamic Island prompt when a Winova-capable
/// Bluetooth phone connects while `bt_sync` is not yet enabled. Clicking
/// 「查看详情」 opens `winova-settings.exe --section phone`.
pub fn show_bt_feature_prompt(device_id: String, device_name: String) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    if bt_prompt_is_dismissed(&device_id) {
        return;
    }
    if let Ok(mut slot) = PENDING_BT_PROMPT.lock() {
        *slot = Some((device_id, device_name));
    }
    post(BT_PROMPT_SHOW);
}

fn bt_prompt_dismissed_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|d| d.join("Winova").join("bt-prompt-dismissed.json"))
}

fn bt_prompt_is_dismissed(device_id: &str) -> bool {
    let Some(path) = bt_prompt_dismissed_path() else {
        return false;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    serde_json::from_slice::<Vec<String>>(&bytes)
        .ok()
        .is_some_and(|list| list.iter().any(|id| id == device_id))
}

fn dismiss_bt_prompt_forever(device_id: &str) {
    let Some(path) = bt_prompt_dismissed_path() else {
        return;
    };
    let mut list: Vec<String> = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if !list.iter().any(|id| id == device_id) {
        list.push(device_id.to_owned());
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            let _ = std::fs::write(path, bytes);
        }
    }
}

/// Launches `winova-settings.exe --section <section>` detached from the shell.
pub(crate) fn open_settings_section(section: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let settings = dir.join("winova-settings.exe");
    if settings.is_file() {
        let _ = std::process::Command::new(settings)
            .args(["--section", section])
            .spawn();
    }
}

// Timers (all stopped when idle/hidden)
const ANIM_TIMER: usize = 1;
const EXPIRY_TIMER: usize = 2;
const OUTSIDE_TIMER: usize = 3;
/// Background smart auto-refresh for AI provider quotas (no manual button needed).
const USAGE_TIMER: usize = 4;

const FRAME_MS: u32 = 16;
const EXPIRY_MS: u32 = 250;
const OUTSIDE_MS: u32 = 50;
const USAGE_AUTO_MS: u32 = 3 * 60 * 1000;

// Plump Apple-grade visual tokens (logical px at 96 DPI).
// Generous pill backdrop around unchanged inner content sizes so circular left
// badges sit concentrically inside the semicircular ends (`(38 - 22) / 2 = 8px`).
const TOP_MARGIN: f32 = 3.0;
const COMPACT_H: f32 = 38.0;
const COMPACT_RADIUS: f32 = 19.0;
const SPLIT_GAP: f32 = 8.0;
const EXPANDED_RADIUS: f32 = 30.0;
const SHADOW_PAD: f32 = 22.0;

/// Pure 100% opaque obsidian Dynamic Island surface (`#0B0D12`, alpha 255).
const ISLAND_BG: Color = rgba(11, 13, 18, 255);
/// Hairline neutral rim (`rgba(255,255,255,0.14)`).
const ISLAND_RIM: Color = rgba(255, 255, 255, 36);
/// Signature emerald green for completed AI `[Icon | ✓]`, call answer & copied OTP.
const EMERALD: Color = rgba(48, 209, 88, 255);
/// Signature amber for AI waiting-for-approval & auto-lock warning.
const AMBER: Color = rgba(255, 159, 10, 255);
/// Signature crimson red for incoming call decline.
const CRIMSON: Color = rgba(255, 69, 58, 255);
/// Signature sky blue for SMS / LAN Drop / Bluetooth.
const SKY: Color = rgba(56, 189, 248, 255);

// Timeouts
const MUSIC_PAUSE_TTL: Duration = Duration::from_secs(8);
const AGENT_DONE_ACK_DELAY: Duration = Duration::from_millis(800);
const SMS_TTL: Duration = Duration::from_secs(14);
const SMS_COPIED_TTL: Duration = Duration::from_millis(1400);

thread_local! {
    static ISLAND: RefCell<Option<DynamicIsland>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(true);
static EXPANDED: AtomicBool = AtomicBool::new(false);
static PHONE_SYNC_ENABLED: AtomicBool = AtomicBool::new(false);
static PHONE_SYNC_PORT: AtomicU16 = AtomicU16::new(53317);

static PENDING_EVENTS: OnceLock<Mutex<VecDeque<IslandEvent>>> = OnceLock::new();
static LAST_FOREGROUND: OnceLock<Mutex<(String, String)>> = OnceLock::new();
static SOUND_CALLBACK: OnceLock<Mutex<Option<Box<dyn Fn(IslandSoundCue) + Send + Sync>>>> =
    OnceLock::new();
static CANCEL_LOCK_CALLBACK: OnceLock<Mutex<Option<Box<dyn Fn() + Send + Sync>>>> =
    OnceLock::new();

/// Sound cues emitted by the Dynamic Island for the sound engine to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IslandSoundCue {
    SmsOtp,
    AiDone,
    DropDone,
    CallStart,
    CallStop,
}

pub fn set_sound_handler(handler: impl Fn(IslandSoundCue) + Send + Sync + 'static) {
    let lock = SOUND_CALLBACK.get_or_init(|| Mutex::new(None));
    if let Ok(mut slot) = lock.lock() {
        *slot = Some(Box::new(handler));
    }
}

pub fn set_cancel_lock_handler(handler: impl Fn() + Send + Sync + 'static) {
    let lock = CANCEL_LOCK_CALLBACK.get_or_init(|| Mutex::new(None));
    if let Ok(mut slot) = lock.lock() {
        *slot = Some(Box::new(handler));
    }
}

/// Whether the Dynamic Island is currently enabled in user settings.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

fn emit_sound(cue: IslandSoundCue) {
    if let Some(lock) = SOUND_CALLBACK.get()
        && let Ok(guard) = lock.lock()
        && let Some(cb) = guard.as_ref()
    {
        cb(cue);
    }
}

fn trigger_cancel_lock() {
    if let Some(lock) = CANCEL_LOCK_CALLBACK.get()
        && let Ok(guard) = lock.lock()
        && let Some(cb) = guard.as_ref()
    {
        cb();
    }
}

fn event_queue() -> &'static Mutex<VecDeque<IslandEvent>> {
    PENDING_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn foreground_slot() -> &'static Mutex<(String, String)> {
    LAST_FOREGROUND.get_or_init(|| Mutex::new((String::new(), String::new())))
}

/// Starts (or restarts) the Dynamic Island host window and local Named Pipe server.
pub fn start(gfx: &Gfx, enabled: bool, phone_sync: bool, phone_port: u16) -> Result<()> {
    stop();
    ENABLED.store(enabled, Ordering::Release);
    PHONE_SYNC_ENABLED.store(phone_sync, Ordering::Release);
    PHONE_SYNC_PORT.store(phone_port, Ordering::Release);
    if !enabled {
        return Ok(());
    }
    let island = DynamicIsland::new(gfx)?;
    WINDOW.store(island.hwnd.0 as isize, Ordering::Release);
    ISLAND.with(|cell| *cell.borrow_mut() = Some(island));
    Ok(())
}

/// Stops the Dynamic Island window and its Named Pipe server.
pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    EXPANDED.store(false, Ordering::Release);
    emit_sound(IslandSoundCue::CallStop);
    let dropped = ISLAND.with(|cell| cell.borrow_mut().take());
    drop(dropped);
}

/// Hot-syncs config toggles (`dynamicIsland`, `phoneSync.enabled`, `phoneSync.port`).
pub fn sync_config(gfx: &Gfx, enabled: bool, phone_sync: bool, phone_port: u16) {
    let was = ENABLED.swap(enabled, Ordering::AcqRel);
    PHONE_SYNC_ENABLED.store(phone_sync, Ordering::Release);
    PHONE_SYNC_PORT.store(phone_port, Ordering::Release);
    if !enabled {
        stop();
        return;
    }
    if !was || WINDOW.load(Ordering::Acquire) == 0 {
        if let Err(err) = start(gfx, true, phone_sync, phone_port) {
            eprintln!("winova: island start failed: {err:#}");
        }
        return;
    }
    post(CONFIG_SYNC);
}

/// Pushes an `IslandEvent` from any thread (Named Pipe server, agent watcher,
/// notification watcher, control center, bluetooth watcher, BLE lock, etc.).
pub fn push_event(event: IslandEvent) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    if let Ok(mut q) = event_queue().lock() {
        if q.len() >= 32 {
            q.pop_front();
        }
        q.push_back(event);
    }
    post(IPC_EVENT);
}

/// Convenience helper for transient system toasts (Bluetooth, Focus, etc.).
pub fn push_toast(
    kind: ToastKind,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    duration_ms: u32,
) {
    push_event(IslandEvent::Toast {
        kind,
        title: title.into(),
        subtitle: subtitle.into(),
        duration_ms,
    });
}

/// Called by `app.rs` whenever foreground window changes so completed AI
/// badges (`[AI Icon | ✓]`) auto-dismiss 0.8s after returning to that tool.
pub fn note_foreground(title: &str, exe: &str) {
    if !ENABLED.load(Ordering::Acquire) || WINDOW.load(Ordering::Acquire) == 0 {
        return;
    }
    if let Ok(mut slot) = foreground_slot().lock() {
        slot.0.clear();
        slot.0.push_str(title);
        slot.1.clear();
        slot.1.push_str(exe);
    }
    post(FOREGROUND_CHANGED);
}

/// Re-asserts `WinovaIsland` at the top of the `HWND_TOPMOST` band so clicks
/// on the centered pill are never swallowed by `WinovaMenuBar` after a bar
/// refresh or minute clock tick.
pub fn restack_above() {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut _);
    // SAFETY: Z-order only on our own live window when currently shown.
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Called by `app.rs` when fullscreen state transitions so the Dynamic Island
/// hides immediately before an exclusive-fullscreen app switches display mode,
/// even if the game's window is smaller than the desktop resolution.
pub fn set_fullscreen(active: bool) {
    if !ENABLED.load(Ordering::Acquire) || WINDOW.load(Ordering::Acquire) == 0 {
        return;
    }
    if active {
        ISLAND.with(|cell| {
            if let Ok(mut g) = cell.try_borrow_mut()
                && let Some(island) = g.as_mut()
            {
                island.expanded = None;
                island.hide_immediately();
            }
        });
    } else {
        post(FOREGROUND_CHANGED);
    }
}

/// Dismisses any expanded Dynamic Island card (e.g. on `Esc`). Thread-safe.
pub fn dismiss_expanded() {
    if EXPANDED.load(Ordering::Acquire) {
        post(DISMISS_EXPANDED);
    }
}

/// Thread-safe expanded state query (used by `WH_KEYBOARD_LL` for `Esc`).
pub fn is_expanded() -> bool {
    WINDOW.load(Ordering::Acquire) != 0 && EXPANDED.load(Ordering::Acquire)
}

fn post(msg: u32) {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: Posting to our own live Dynamic Island HWND.
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Second-order damped harmonic oscillator used for Apple-style elastic morphs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spring2 {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring2 {
    pub const fn new(initial: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
        }
    }

    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }

    /// Steps the spring forward by `dt` seconds with angular frequency `omega`
    /// and damping ratio `zeta` (`< 1.0` underdamped overshoot, `1.0` critical).
    pub fn step(&mut self, dt: f32, omega: f32, zeta: f32, instant: bool) -> bool {
        if instant {
            let moved = (self.value - self.target).abs() > 0.001 || self.velocity.abs() > 0.001;
            self.value = self.target;
            self.velocity = 0.0;
            return moved;
        }
        let sub_dt = (dt.clamp(0.001, 0.05)) * 0.5;
        let k = omega * omega;
        let c = 2.0 * zeta * omega;
        for _ in 0..2 {
            let force = -k * (self.value - self.target) - c * self.velocity;
            self.velocity += force * sub_dt;
            self.value += self.velocity * sub_dt;
        }
        if (self.value - self.target).abs() < 0.12 && self.velocity.abs() < 0.6 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    #[cfg(test)]
    pub fn settled(&self) -> bool {
        (self.value - self.target).abs() < 0.12 && self.velocity.abs() < 0.6
    }
}

#[derive(Clone, Debug)]
struct AgentActivity {
    tool: AgentTool,
    state: AgentRunState,
    title: String,
    subtitle: String,
    window_hint: Option<String>,
    artifact_path: Option<String>,
    ack_deadline: Option<Instant>,
}

#[derive(Clone, Debug)]
struct SmsActivity {
    sender: String,
    code: String,
    preview: String,
    copied: bool,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct ApprovalActivity {
    id: String,
    tool: AgentTool,
    title: String,
    detail: String,
    expires_at: Instant,
    total_secs: u32,
}

#[derive(Clone, Debug)]
struct CallActivity {
    caller: String,
    number: String,
    muted: bool,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct LockCountdownActivity {
    seconds_left: u32,
    device_name: String,
}

#[derive(Clone, Debug)]
struct ToastActivity {
    kind: ToastKind,
    title: String,
    subtitle: String,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct ProgressActivity {
    id: String,
    kind: ToastKind,
    title: String,
    subtitle: String,
    fraction: f32,
    done: bool,
    expires_at: Option<Instant>,
}

#[derive(Clone, Debug)]
struct BtPromptActivity {
    device_id: String,
    device_name: String,
    expires_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    Approval,
    Call,
    LockCountdown,
    Sms,
    BtPrompt,
    Toast,
    Progress,
    Agent,
    Music,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitAction {
    Expand(SlotKind),
    Collapse,
    MusicPrev,
    MusicToggle,
    MusicNext,
    CopySms,
    FocusAgent,
    SendArtifactToPhone,
    DismissAgent,
    DismissSms,
    RefreshUsage,
    CallAnswer,
    CallReject,
    CallMute,
    CancelLock,
    ApproveAgent,
    RejectAgent,
    OpenBtFeatureSettings,
    DismissBtPrompt,
}

struct HitZone {
    bounds: (f32, f32, f32, f32),
    action: HitAction,
}

impl HitZone {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.bounds.0 && x < self.bounds.2 && y >= self.bounds.1 && y < self.bounds.3
    }
}

struct DynamicIsland {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,

    // Persistent main pill visuals
    pill_host: ContainerVisual,
    pill_shape_visual: ShapeVisual,
    pill_geom: CompositionRoundedRectangleGeometry,
    pill_shape: CompositionSpriteShape,
    pill_content: ContainerVisual,
    pill_clip_geom: CompositionRoundedRectangleGeometry,

    // Persistent secondary split-pill visuals
    split_host: ContainerVisual,
    split_shape_visual: ShapeVisual,
    split_geom: CompositionRoundedRectangleGeometry,
    split_shape: CompositionSpriteShape,
    split_content: ContainerVisual,

    // Music EQ animated bars (zero-alloc per frame)
    eq_bars: Vec<ShapeVisual>,
    eq_phase: f32,

    // Music expanded progress bar fill (zero-alloc live DComp geometry update)
    music_progress_geom: Option<CompositionRoundedRectangleGeometry>,
    music_progress_visual: Option<ShapeVisual>,
    music_progress_rail: (f32, f32, f32, f32),

    // Approval countdown bar fill (zero-alloc 60fps shrinking)
    approval_progress_geom: Option<CompositionRoundedRectangleGeometry>,
    approval_progress_visual: Option<ShapeVisual>,
    approval_progress_rail: (f32, f32, f32, f32),

    // Springs (logical px)
    w_spring: Spring2,
    h_spring: Spring2,
    r_spring: Spring2,
    opacity_spring: Spring2,
    split_w_spring: Spring2,
    split_gap_spring: Spring2,
    content_alpha: Spring2,
    rim_glow: f32,
    rim_accent: Color,
    check_pop: Spring2,

    // Live sources
    media_watch: Option<media::Watch>,
    track: Option<Track>,
    music_paused_at: Option<Instant>,
    usage: Option<UsageMonitor>,
    _pipe: Option<PipeServer>,

    approval: Option<ApprovalActivity>,
    call: Option<CallActivity>,
    lock_countdown: Option<LockCountdownActivity>,
    agent: Option<AgentActivity>,
    sms: Option<SmsActivity>,
    bt_prompt: Option<BtPromptActivity>,
    toast: Option<ToastActivity>,
    progress: Option<ProgressActivity>,

    // UI state
    expanded: Option<SlotKind>,
    primary: Option<SlotKind>,
    secondary: Option<SlotKind>,
    hits: Vec<HitZone>,
    _labels: Vec<LabelBrush>,
    last_frame: Instant,
    animating: bool,
    shown: bool,
    scale: f32,
    screen: RECT,
    win_w: i32,
    win_h: i32,
}

impl DynamicIsland {
    fn new(gfx: &Gfx) -> Result<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaIsland");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(island_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova Dynamic Island"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            window_frame::card(hwnd, true);
            hwnd
        };

        let c = &gfx.compositor;
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
        let screen = primary_monitor().map_or(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            |m| m.screen,
        );

        let root = c.CreateContainerVisual()?;
        root.SetOpacity(0.0)?;

        // Main pill shell
        let pill_host = c.CreateContainerVisual()?;
        let pill_geom = c.CreateRoundedRectangleGeometry()?;
        pill_geom.SetSize(Vector2::new(96.0 * scale, COMPACT_H * scale))?;
        pill_geom.SetCornerRadius(Vector2::new(COMPACT_RADIUS * scale, COMPACT_RADIUS * scale))?;
        let pill_shape = c.CreateSpriteShapeWithGeometry(&pill_geom)?;
        pill_shape.SetFillBrush(&c.CreateColorBrushWithColor(ISLAND_BG)?)?;
        pill_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(ISLAND_RIM)?)?;
        pill_shape.SetStrokeThickness(1.0)?;
        let pill_shape_visual = c.CreateShapeVisual()?;
        pill_shape_visual.Shapes()?.Append(&pill_shape)?;

        let pill_clip_geom = c.CreateRoundedRectangleGeometry()?;
        pill_clip_geom.SetSize(Vector2::new(96.0 * scale, COMPACT_H * scale))?;
        pill_clip_geom.SetCornerRadius(Vector2::new(COMPACT_RADIUS * scale, COMPACT_RADIUS * scale))?;
        let pill_content = c.CreateContainerVisual()?;
        pill_content.SetClip(&c.CreateGeometricClipWithGeometry(&pill_clip_geom)?)?;

        pill_host.Children()?.InsertAtTop(&pill_shape_visual)?;
        pill_host.Children()?.InsertAtTop(&pill_content)?;
        root.Children()?.InsertAtTop(&pill_host)?;

        // Secondary split pill shell
        let split_host = c.CreateContainerVisual()?;
        split_host.SetIsVisible(false)?;
        let split_geom = c.CreateRoundedRectangleGeometry()?;
        split_geom.SetSize(Vector2::new(COMPACT_H * scale, COMPACT_H * scale))?;
        split_geom.SetCornerRadius(Vector2::new(COMPACT_RADIUS * scale, COMPACT_RADIUS * scale))?;
        let split_shape = c.CreateSpriteShapeWithGeometry(&split_geom)?;
        split_shape.SetFillBrush(&c.CreateColorBrushWithColor(ISLAND_BG)?)?;
        split_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(ISLAND_RIM)?)?;
        split_shape.SetStrokeThickness(1.0)?;
        let split_shape_visual = c.CreateShapeVisual()?;
        split_shape_visual.Shapes()?.Append(&split_shape)?;
        let split_content = c.CreateContainerVisual()?;
        split_host.Children()?.InsertAtTop(&split_shape_visual)?;
        split_host.Children()?.InsertAtTop(&split_content)?;
        root.Children()?.InsertAtTop(&split_host)?;

        target.SetRoot(&root)?;

        let pipe = PipeServer::start(push_event)
            .inspect_err(|e| eprintln!("winova: island pipe unavailable: {e}"))
            .ok();

        let media_watch = media::Watch::start(hwnd, MEDIA_CHANGED);
        let mut usage_mon = UsageMonitor::new(hwnd.0 as isize, USAGE_CHANGED);
        // Smart background warm-up & periodic auto-refresh timer so quotas are
        // always fresh without the user ever clicking a manual Refresh button.
        if usage::active_providers().any() {
            usage_mon.refresh(false);
        }
        unsafe {
            SetTimer(Some(hwnd), USAGE_TIMER, USAGE_AUTO_MS, None);
        }
        let usage = Some(usage_mon);

        Ok(Self {
            hwnd,
            _target: target,
            compositor: c.clone(),
            root,
            pill_host,
            pill_shape_visual,
            pill_geom,
            pill_shape,
            pill_content,
            pill_clip_geom,
            split_host,
            split_shape_visual,
            split_geom,
            split_shape,
            split_content,
            eq_bars: Vec::new(),
            eq_phase: 0.0,
            music_progress_geom: None,
            music_progress_visual: None,
            music_progress_rail: (0.0, 0.0, 0.0, 0.0),
            approval_progress_geom: None,
            approval_progress_visual: None,
            approval_progress_rail: (0.0, 0.0, 0.0, 0.0),
            w_spring: Spring2::new(96.0),
            h_spring: Spring2::new(COMPACT_H),
            r_spring: Spring2::new(COMPACT_RADIUS),
            opacity_spring: Spring2::new(0.0),
            split_w_spring: Spring2::new(0.0),
            split_gap_spring: Spring2::new(0.0),
            content_alpha: Spring2::new(1.0),
            rim_glow: 0.0,
            rim_accent: EMERALD,
            check_pop: Spring2::new(0.0),
            media_watch,
            track: None,
            music_paused_at: None,
            usage,
            _pipe: pipe,
            approval: None,
            call: None,
            lock_countdown: None,
            agent: None,
            sms: None,
            bt_prompt: None,
            toast: None,
            progress: None,
            expanded: None,
            primary: None,
            secondary: None,
            hits: Vec::new(),
            _labels: Vec::new(),
            last_frame: Instant::now(),
            animating: false,
            shown: false,
            scale,
            screen,
            win_w: 1,
            win_h: 1,
        })
    }

    fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    fn lite(&self) -> bool {
        crate::effects::tier() == crate::effects::Tier::Lite
    }

    fn instant(&self) -> bool {
        !system::motion_enabled()
    }

    fn resolve_slots(&self) -> (Option<SlotKind>, Option<SlotKind>) {
        let now = Instant::now();
        let has_approval = self.approval.as_ref().is_some_and(|a| now < a.expires_at);
        let has_call = self.call.as_ref().is_some_and(|c| now < c.expires_at);
        let has_lock = self.lock_countdown.is_some();
        let has_sms = self.sms.as_ref().is_some_and(|s| now < s.expires_at);
        let has_bt_prompt = self.bt_prompt.as_ref().is_some_and(|b| now < b.expires_at);
        let has_toast = self.toast.as_ref().is_some_and(|t| now < t.expires_at);
        let has_progress = self
            .progress
            .as_ref()
            .is_some_and(|p| p.expires_at.is_none_or(|e| now < e));
        let has_agent = self.agent.is_some();
        let has_music = self.music_active(now);

        let mut active: Vec<SlotKind> = Vec::with_capacity(8);
        if has_approval {
            active.push(SlotKind::Approval);
        }
        if has_call {
            active.push(SlotKind::Call);
        }
        if has_lock {
            active.push(SlotKind::LockCountdown);
        }
        if has_sms {
            active.push(SlotKind::Sms);
        }
        if has_bt_prompt {
            active.push(SlotKind::BtPrompt);
        }
        if has_toast {
            active.push(SlotKind::Toast);
        }
        if has_progress {
            active.push(SlotKind::Progress);
        }
        if has_agent {
            active.push(SlotKind::Agent);
        }
        if has_music {
            active.push(SlotKind::Music);
        }

        match active.as_slice() {
            [] => (None, None),
            [a] => (Some(*a), None),
            [a, b, ..] => (Some(*a), Some(*b)),
        }
    }

    fn music_active(&self, now: Instant) -> bool {
        let Some(track) = &self.track else {
            return false;
        };
        if track.playing {
            return true;
        }
        self.music_paused_at
            .is_some_and(|paused| now.saturating_duration_since(paused) < MUSIC_PAUSE_TTL)
    }

    /// Plump, balanced Apple Dynamic Island proportions with generous breathing
    /// room around unchanged inner content sizes.
    fn target_metrics(&self) -> (f32, f32, f32, f32, f32) {
        if let Some(exp) = self.expanded {
            let (w, h) = match exp {
                SlotKind::Approval => (372.0, 148.0),
                SlotKind::Call => (356.0, 148.0),
                SlotKind::LockCountdown => (340.0, 122.0),
                SlotKind::Music => {
                    let has_timeline = self.track.as_ref().is_some_and(|t| t.timeline.is_some());
                    (356.0, if has_timeline { 162.0 } else { 146.0 })
                }
                SlotKind::Sms => (348.0, 140.0),
                SlotKind::BtPrompt => (368.0, 134.0),
                SlotKind::Agent => {
                    let extra = self.usage_section_height();
                    (382.0, 122.0 + extra)
                }
                SlotKind::Progress => (352.0, 128.0),
                SlotKind::Toast => (330.0, 106.0),
            };
            return (w, h, EXPANDED_RADIUS, 0.0, 0.0);
        }

        let Some(primary) = self.primary else {
            return (108.0, COMPACT_H, COMPACT_RADIUS, 0.0, 0.0);
        };

        let main_w = match primary {
            SlotKind::Approval => 264.0,
            SlotKind::Call => 278.0,
            SlotKind::LockCountdown => 258.0,
            SlotKind::Sms => 250.0,
            SlotKind::BtPrompt => 264.0,
            SlotKind::Toast => 222.0,
            SlotKind::Progress => 232.0,
            SlotKind::Music => 212.0,
            SlotKind::Agent => match self.agent.as_ref().map(|a| a.state) {
                // Signature compact twin-badge pill `[AI Tool Icon | ✓]`
                Some(AgentRunState::Done) => 100.0,
                Some(AgentRunState::Waiting) => 232.0,
                _ => 210.0,
            },
        };

        let (split_w, split_gap) = match self.secondary {
            None => (0.0, 0.0),
            Some(SlotKind::Agent)
                if self.agent.as_ref().is_some_and(|a| a.state == AgentRunState::Done) =>
            {
                (80.0, SPLIT_GAP)
            }
            Some(_) => (COMPACT_H, SPLIT_GAP),
        };

        (main_w, COMPACT_H, COMPACT_RADIUS, split_w, split_gap)
    }

    fn drain_ipc_events(&mut self, gfx: &Gfx) -> Result<()> {
        let events: Vec<IslandEvent> = event_queue()
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        if events.is_empty() {
            return Ok(());
        }
        let mut trigger_glow = None;
        for ev in events {
            match ev {
                IslandEvent::AgentState {
                    tool,
                    state,
                    title,
                    subtitle,
                    window_hint,
                    artifact_path,
                } => match state {
                    AgentRunState::Clear => {
                        if self.agent.as_ref().is_some_and(|a| a.tool == tool) {
                            self.agent = None;
                            if self.expanded == Some(SlotKind::Agent) {
                                self.expanded = None;
                            }
                        }
                    }
                    other => {
                        let same_state = self
                            .agent
                            .as_ref()
                            .is_some_and(|a| a.tool == tool && a.state == other);
                        if !same_state {
                            if other == AgentRunState::Done {
                                self.check_pop.snap(0.0);
                                self.check_pop.target = 1.0;
                                trigger_glow = Some(EMERALD);
                                emit_sound(IslandSoundCue::AiDone);
                                // Smart refresh right after an agent finishes a task.
                                if let Some(u) = &mut self.usage {
                                    u.refresh_if_older_than(Duration::from_secs(60));
                                }
                            } else if other == AgentRunState::Waiting {
                                trigger_glow = Some(AMBER);
                            } else {
                                let (r, g, b) = tool.accent_rgb();
                                trigger_glow = Some(rgba(r, g, b, 255));
                            }
                        }
                        self.agent = Some(AgentActivity {
                            tool,
                            state: other,
                            title,
                            subtitle,
                            window_hint,
                            artifact_path,
                            ack_deadline: None,
                        });
                    }
                },
                IslandEvent::SmsOtp {
                    sender,
                    code,
                    preview,
                    auto_copied,
                } => {
                    // 5-second dedup when both Bluetooth (winova-bt) and Wi-Fi (winova-drop)
                    // deliver the same OTP code simultaneously.
                    let duplicate = self.sms.as_ref().is_some_and(|prev| {
                        prev.code == code && prev.expires_at > Instant::now() + SMS_TTL - Duration::from_secs(5)
                    });
                    if !duplicate {
                        trigger_glow = Some(if auto_copied { EMERALD } else { SKY });
                        emit_sound(IslandSoundCue::SmsOtp);
                        self.sms = Some(SmsActivity {
                            sender,
                            code,
                            preview,
                            copied: auto_copied,
                            expires_at: Instant::now() + SMS_TTL,
                        });
                    }
                }
                IslandEvent::IncomingCall {
                    caller,
                    number,
                    state,
                } => match state {
                    CallState::Ringing => {
                        let caller_display = if caller.trim().is_empty() {
                            "来电提醒".to_owned()
                        } else {
                            caller
                        };
                        // If a call is already ringing (e.g. from HFP `RING` followed by `+CLIP`
                        // or simultaneous Wi-Fi + Bluetooth), update caller/number in place
                        // without restarting the ringtone loop!
                        if let Some(existing) = &mut self.call {
                            if !caller_display.is_empty() && caller_display != "来电提醒" {
                                existing.caller = caller_display;
                            }
                            if !number.trim().is_empty() {
                                existing.number = number;
                            }
                            existing.expires_at = Instant::now() + Duration::from_secs(45);
                        } else {
                            trigger_glow = Some(EMERALD);
                            emit_sound(IslandSoundCue::CallStart);
                            self.call = Some(CallActivity {
                                caller: caller_display,
                                number,
                                muted: false,
                                expires_at: Instant::now() + Duration::from_secs(45),
                            });
                            self.expanded = Some(SlotKind::Call);
                        }
                    }
                    CallState::Answered | CallState::Ended => {
                        emit_sound(IslandSoundCue::CallStop);
                        self.call = None;
                        if self.expanded == Some(SlotKind::Call) {
                            self.expanded = None;
                        }
                    }
                },
                IslandEvent::LockCountdown {
                    seconds_left,
                    device_name,
                } => {
                    if seconds_left == 0 {
                        self.lock_countdown = None;
                        if self.expanded == Some(SlotKind::LockCountdown) {
                            self.expanded = None;
                        }
                    } else {
                        trigger_glow = Some(AMBER);
                        self.lock_countdown = Some(LockCountdownActivity {
                            seconds_left,
                            device_name,
                        });
                    }
                }
                IslandEvent::QrShare {
                    title,
                    subtitle,
                    url,
                    qr_svg,
                } => {
                    crate::qr_popup::show(gfx, &title, &subtitle, &url, &qr_svg);
                    trigger_glow = Some(SKY);
                    self.toast = Some(ToastActivity {
                        kind: ToastKind::Drop,
                        title: "扫码传手机已就绪".to_owned(),
                        subtitle: title,
                        expires_at: Instant::now() + Duration::from_millis(2600),
                    });
                }
                IslandEvent::Toast {
                    kind,
                    title,
                    subtitle,
                    duration_ms,
                } => {
                    let ms = duration_ms.clamp(1200, 8000);
                    if kind == ToastKind::Drop {
                        emit_sound(IslandSoundCue::DropDone);
                    }
                    trigger_glow = Some(match kind {
                        ToastKind::Drop | ToastKind::Bluetooth | ToastKind::Sms => SKY,
                        ToastKind::Ai | ToastKind::Clipboard | ToastKind::Call => EMERALD,
                        ToastKind::Lock => AMBER,
                        ToastKind::Focus => rgba(168, 85, 247, 255),
                        ToastKind::Info => rgba(255, 255, 255, 200),
                    });
                    self.toast = Some(ToastActivity {
                        kind,
                        title,
                        subtitle,
                        expires_at: Instant::now() + Duration::from_millis(u64::from(ms)),
                    });
                }
                IslandEvent::Progress {
                    id,
                    kind,
                    title,
                    subtitle,
                    fraction,
                    done,
                    ..
                } => {
                    trigger_glow = Some(if done { EMERALD } else { SKY });
                    self.progress = Some(ProgressActivity {
                        id,
                        kind,
                        title,
                        subtitle,
                        fraction: fraction.clamp(-1.0, 1.0),
                        done,
                        expires_at: if done {
                            Some(Instant::now() + Duration::from_secs(3))
                        } else {
                            None
                        },
                    });
                }
                IslandEvent::AgentApprovalRequest {
                    id,
                    tool,
                    title,
                    detail,
                    timeout_secs,
                } => {
                    // Reject any superseded pending request so its MCP caller never hangs.
                    if let Some(prev) = self.approval.take() {
                        std::thread::spawn(move || {
                            let _ = send_approval_reply(&ApprovalReply {
                                id: prev.id,
                                approved: false,
                                reason: "superseded".to_owned(),
                            });
                        });
                    }
                    let secs = timeout_secs.clamp(5, 300);
                    trigger_glow = Some(AMBER);
                    emit_sound(IslandSoundCue::AiDone);
                    self.approval = Some(ApprovalActivity {
                        id,
                        tool,
                        title: if title.trim().is_empty() {
                            "AI 请求执行高风险操作".to_owned()
                        } else {
                            title
                        },
                        detail,
                        expires_at: Instant::now() + Duration::from_secs(u64::from(secs)),
                        total_secs: secs,
                    });
                    self.expanded = Some(SlotKind::Approval);
                }
                IslandEvent::Clear { id } => {
                    if let Some(target_id) = id {
                        if self.progress.as_ref().is_some_and(|p| p.id == target_id) {
                            self.progress = None;
                        }
                        if self.approval.as_ref().is_some_and(|a| a.id == target_id)
                            && let Some(prev) = self.approval.take()
                        {
                            std::thread::spawn(move || {
                                let _ = send_approval_reply(&ApprovalReply {
                                    id: prev.id,
                                    approved: false,
                                    reason: "cleared".to_owned(),
                                });
                            });
                            if self.expanded == Some(SlotKind::Approval) {
                                self.expanded = None;
                            }
                        }
                    } else {
                        emit_sound(IslandSoundCue::CallStop);
                        if let Some(prev) = self.approval.take() {
                            std::thread::spawn(move || {
                                let _ = send_approval_reply(&ApprovalReply {
                                    id: prev.id,
                                    approved: false,
                                    reason: "cleared".to_owned(),
                                });
                            });
                        }
                        self.call = None;
                        self.lock_countdown = None;
                        self.agent = None;
                        self.sms = None;
                        self.toast = None;
                        self.progress = None;
                        self.expanded = None;
                    }
                }
            }
        }
        if let Some(color) = trigger_glow {
            self.rim_accent = color;
            self.rim_glow = if self.lite() { 0.0 } else { 1.0 };
        }
        self.on_state_changed(gfx, true)
    }

    fn on_media_changed(&mut self, gfx: &Gfx) -> Result<()> {
        let next = self.media_watch.as_ref().and_then(media::Watch::snapshot);
        match (&self.track, &next) {
            (Some(old), Some(new)) if old.playing && !new.playing => {
                self.music_paused_at = Some(Instant::now());
            }
            (_, Some(new)) if new.playing => {
                self.music_paused_at = None;
            }
            (_, None) => {
                self.music_paused_at = None;
                if self.expanded == Some(SlotKind::Music) {
                    self.expanded = None;
                }
            }
            _ => {}
        }
        let track_switched = self
            .track
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(a, b)| a.title != b.title);
        self.track = next;
        if track_switched && !self.lite() {
            self.rim_accent = rgba(120, 210, 255, 255);
            self.rim_glow = 0.75;
        }
        self.on_state_changed(gfx, track_switched)
    }

    fn on_foreground_changed(&mut self, gfx: &Gfx) -> Result<()> {
        if crate::hud::fullscreen_app() && self.shown {
            self.expanded = None;
            self.hide_immediately();
            return Ok(());
        }
        let (title, exe) = foreground_slot()
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        if let Some(agent) = &mut self.agent
            && agent.state == AgentRunState::Done
            && agent.ack_deadline.is_none()
            && agent
                .tool
                .matches_foreground(&title, &exe, agent.window_hint.as_deref())
        {
            agent.ack_deadline = Some(Instant::now() + AGENT_DONE_ACK_DELAY);
            self.ensure_expiry_timer();
        }
        if !self.shown && !crate::hud::fullscreen_app() {
            let (p, _) = self.resolve_slots();
            if p.is_some() {
                self.on_state_changed(gfx, false)?;
            }
        }
        Ok(())
    }

    fn on_expiry_tick(&mut self, gfx: &Gfx) -> Result<()> {
        let now = Instant::now();
        let mut changed = false;

        if self.approval.as_ref().is_some_and(|a| now >= a.expires_at) {
            if let Some(prev) = self.approval.take() {
                std::thread::spawn(move || {
                    let _ = send_approval_reply(&ApprovalReply {
                        id: prev.id,
                        approved: false,
                        reason: "timeout".to_owned(),
                    });
                });
            }
            if self.expanded == Some(SlotKind::Approval) {
                self.expanded = None;
            }
            changed = true;
        }
        if self.call.as_ref().is_some_and(|c| now >= c.expires_at) {
            emit_sound(IslandSoundCue::CallStop);
            self.call = None;
            if self.expanded == Some(SlotKind::Call) {
                self.expanded = None;
            }
            changed = true;
        }
        if self.sms.as_ref().is_some_and(|s| now >= s.expires_at) {
            self.sms = None;
            if self.expanded == Some(SlotKind::Sms) {
                self.expanded = None;
            }
            changed = true;
        }
        if self.bt_prompt.as_ref().is_some_and(|b| now >= b.expires_at) {
            self.bt_prompt = None;
            if self.expanded == Some(SlotKind::BtPrompt) {
                self.expanded = None;
            }
            changed = true;
        }
        if self.toast.as_ref().is_some_and(|t| now >= t.expires_at) {
            self.toast = None;
            if self.expanded == Some(SlotKind::Toast) {
                self.expanded = None;
            }
            changed = true;
        }
        if self
            .progress
            .as_ref()
            .is_some_and(|p| p.expires_at.is_some_and(|e| now >= e))
        {
            self.progress = None;
            if self.expanded == Some(SlotKind::Progress) {
                self.expanded = None;
            }
            changed = true;
        }
        if self
            .agent
            .as_ref()
            .is_some_and(|a| a.ack_deadline.is_some_and(|d| now >= d))
        {
            self.agent = None;
            if self.expanded == Some(SlotKind::Agent) {
                self.expanded = None;
            }
            changed = true;
        }
        if let Some(paused) = self.music_paused_at
            && now.saturating_duration_since(paused) >= MUSIC_PAUSE_TTL
            && self.track.as_ref().is_some_and(|t| !t.playing)
        {
            self.music_paused_at = None;
            if self.expanded == Some(SlotKind::Music) {
                self.expanded = None;
            }
            changed = true;
        }

        if changed {
            self.on_state_changed(gfx, false)?;
        } else if !self.needs_expiry_timer() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), EXPIRY_TIMER);
            }
        }
        Ok(())
    }

    fn needs_expiry_timer(&self) -> bool {
        self.approval.is_some()
            || self.call.is_some()
            || self.sms.is_some()
            || self.bt_prompt.is_some()
            || self.toast.is_some()
            || self.progress.as_ref().is_some_and(|p| p.expires_at.is_some())
            || self.agent.as_ref().is_some_and(|a| a.ack_deadline.is_some())
            || self.music_paused_at.is_some()
    }

    fn ensure_expiry_timer(&self) {
        if self.needs_expiry_timer() {
            unsafe {
                SetTimer(Some(self.hwnd), EXPIRY_TIMER, EXPIRY_MS, None);
            }
        }
    }

    fn on_state_changed(&mut self, gfx: &Gfx, content_crossfade: bool) -> Result<()> {
        if crate::hud::fullscreen_app() {
            self.expanded = None;
            self.hide_immediately();
            return Ok(());
        }

        let (primary, secondary) = self.resolve_slots();
        if let Some(exp) = self.expanded {
            let exists = Some(exp) == primary || Some(exp) == secondary;
            if !exists {
                self.expanded = None;
            }
        }
        let slots_changed = primary != self.primary || secondary != self.secondary;
        self.primary = primary;
        self.secondary = secondary;
        EXPANDED.store(self.expanded.is_some(), Ordering::Release);

        if primary.is_none() && self.expanded.is_none() {
            self.opacity_spring.target = 0.0;
            self.w_spring.target = 84.0;
            self.h_spring.target = COMPACT_H * 0.85;
            self.split_w_spring.target = 0.0;
            self.split_gap_spring.target = 0.0;
            self.stop_outside_timer();
            if self.shown {
                self.start_anim_timer();
            }
            return Ok(());
        }

        if !self.shown
            && let Some(m) = primary_monitor()
        {
            self.screen = m.screen;
            self.scale = m.scale;
        }

        let (tw, th, tr, sw, sg) = self.target_metrics();
        self.w_spring.target = tw;
        self.h_spring.target = th;
        self.r_spring.target = tr;
        self.opacity_spring.target = 1.0;
        self.split_w_spring.target = sw;
        self.split_gap_spring.target = sg;

        if !self.shown {
            self.w_spring.snap((tw * 0.72).max(60.0));
            self.w_spring.target = tw;
            self.h_spring.snap(th * 0.86);
            self.h_spring.target = th;
            self.r_spring.snap(tr);
            self.opacity_spring.snap(0.0);
            self.opacity_spring.target = 1.0;
        }

        if (content_crossfade || slots_changed) && !self.instant() {
            self.content_alpha.snap(0.18);
            self.content_alpha.target = 1.0;
        } else {
            self.content_alpha.snap(1.0);
        }

        self.rebuild_content(gfx)?;
        self.sync_outside_timer();
        self.ensure_expiry_timer();
        self.apply_geometry(true)?;
        self.start_anim_timer();
        Ok(())
    }

    fn sync_outside_timer(&self) {
        if self.expanded.is_some() {
            unsafe {
                SetTimer(Some(self.hwnd), OUTSIDE_TIMER, OUTSIDE_MS, None);
            }
        } else {
            self.stop_outside_timer();
        }
    }

    fn stop_outside_timer(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
        }
    }

    fn needs_live_music_progress(&self) -> bool {
        (self.expanded == Some(SlotKind::Music)
            && self.music_progress_geom.is_some()
            && self
                .track
                .as_ref()
                .is_some_and(|t| t.playing && t.timeline.is_some()))
            || (self.expanded == Some(SlotKind::Approval)
                && self.approval_progress_geom.is_some()
                && self.approval.is_some())
    }

    fn update_approval_progress(&mut self) -> bool {
        let Some(geom) = &self.approval_progress_geom else {
            return false;
        };
        let Some(approval) = &self.approval else {
            return false;
        };
        let (bar_x, bar_y, bar_w, bar_h) = self.approval_progress_rail;
        if bar_w <= 0.0 || bar_h <= 0.0 {
            return false;
        }
        let rem = approval
            .expires_at
            .saturating_duration_since(Instant::now())
            .as_secs_f32();
        let frac = (rem / (approval.total_secs.max(1) as f32)).clamp(0.0, 1.0);
        let fill_w = if frac > 0.001 {
            (bar_w * frac).max(bar_h).min(bar_w)
        } else {
            0.0
        };
        let _ = geom.SetSize(Vector2::new(fill_w, bar_h));
        if let Some(v) = &self.approval_progress_visual {
            let _ = v.SetOffset(Vector3::new(bar_x, bar_y, 0.0));
            let _ = v.SetSize(Vector2::new(fill_w.max(1.0), bar_h));
        }
        rem > 0.0
    }

    fn update_music_progress(&mut self) -> bool {
        let Some(geom) = &self.music_progress_geom else {
            return false;
        };
        let Some(track) = &self.track else {
            return false;
        };
        let (rail_x, rail_y, rail_w, rail_h) = self.music_progress_rail;
        if rail_w <= 0.0 || rail_h <= 0.0 {
            return false;
        }
        let Some(frac) = track.progress_fraction(Instant::now()) else {
            return false;
        };
        let fill_w = if frac > 0.001 {
            (rail_w * frac).max(rail_h).min(rail_w)
        } else {
            0.0
        };
        let _ = geom.SetSize(Vector2::new(fill_w, rail_h));
        if let Some(v) = &self.music_progress_visual {
            let _ = v.SetOffset(Vector3::new(rail_x, rail_y, 0.0));
            let _ = v.SetSize(Vector2::new(fill_w.max(1.0), rail_h));
        }
        track.playing
    }

    fn start_anim_timer(&mut self) {
        if self.instant() && !self.needs_live_music_progress() {
            let _ = self.step_frame();
            return;
        }
        self.last_frame = Instant::now();
        if !self.animating {
            self.animating = true;
            let interval = if self.instant() { 120 } else { FRAME_MS };
            unsafe {
                SetTimer(Some(self.hwnd), ANIM_TIMER, interval, None);
            }
        }
    }

    fn hide_immediately(&mut self) {
        self.shown = false;
        self.animating = false;
        EXPANDED.store(false, Ordering::Release);
        self.opacity_spring.snap(0.0);
        let _ = self.root.SetOpacity(0.0);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn step_frame(&mut self) -> Result<()> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.004, 0.04);
        self.last_frame = now;

        let instant = self.instant();
        let zeta = if self.lite() { 1.0 } else { 0.72 };
        let omega = 20.5;

        let mut busy = false;
        busy |= self.w_spring.step(dt, omega, zeta, instant);
        busy |= self.h_spring.step(dt, omega, zeta, instant);
        busy |= self.r_spring.step(dt, omega, 0.92, instant);
        busy |= self.opacity_spring.step(dt, 24.0, 1.0, instant);
        busy |= self.split_w_spring.step(dt, omega, zeta, instant);
        busy |= self.split_gap_spring.step(dt, omega, zeta, instant);
        busy |= self.content_alpha.step(dt, 26.0, 1.0, instant);
        busy |= self.check_pop.step(dt, 22.0, 0.62, instant);

        if self.rim_glow > 0.005 {
            self.rim_glow = (self.rim_glow - dt * 1.55).max(0.0);
            busy = true;
        } else {
            self.rim_glow = 0.0;
        }

        // Animate music equalizer bars while playing (Full tier + motion enabled)
        let eq_active = !self.lite()
            && !instant
            && !self.eq_bars.is_empty()
            && self.track.as_ref().is_some_and(|t| t.playing);
        if eq_active {
            self.eq_phase = (self.eq_phase + dt * 7.8) % (std::f32::consts::TAU * 10.0);
            let is_exp = self.expanded == Some(SlotKind::Music);
            let max_h = self.px(if is_exp { 18.0 } else { 14.0 });
            let min_h = self.px(4.0);
            let bar_w = self.px(if is_exp { 3.0 } else { 2.5 }).max(2.0);
            let center_y = self.px(if is_exp { 55.0 } else { COMPACT_H / 2.0 });
            for (idx, bar) in self.eq_bars.iter().enumerate() {
                let f1 = (self.eq_phase * (1.0 + idx as f32 * 0.27) + idx as f32 * 1.3).sin();
                let f2 = (self.eq_phase * 1.7 + idx as f32 * 2.1).cos();
                let norm = ((f1 * 0.6 + f2 * 0.4) * 0.5 + 0.5).clamp(0.0, 1.0);
                let h = (min_h + (max_h - min_h) * norm).round();
                let _ = bar.SetSize(Vector2::new(bar_w, h));
                if let Ok(off) = bar.Offset() {
                    let _ = bar.SetOffset(Vector3::new(off.X, (center_y - h / 2.0).round(), 0.0));
                }
            }
            busy = true;
        }

        if self.update_music_progress() {
            busy = true;
        }
        if self.update_approval_progress() {
            busy = true;
        }

        if self.opacity_spring.target <= 0.001 && self.opacity_spring.value <= 0.02 {
            self.hide_immediately();
            return Ok(());
        }

        self.apply_geometry(false)?;

        if !busy {
            self.animating = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            }
        }
        Ok(())
    }

    fn apply_geometry(&mut self, force_show: bool) -> Result<()> {
        let w = self.px(self.w_spring.value.max(32.0));
        let h = self.px(self.h_spring.value.max(20.0));
        let r = self
            .px(self.r_spring.value.max(6.0))
            .min(w / 2.0)
            .min(h / 2.0);
        let sw = self.px(self.split_w_spring.value.max(0.0));
        let sg = if sw > 2.0 {
            self.px(self.split_gap_spring.value.max(0.0))
        } else {
            0.0
        };
        let pad = if self.lite() {
            2.0
        } else {
            self.px(SHADOW_PAD)
        };

        let total_w = w + sg + sw;
        let win_w = (total_w + pad * 2.0).ceil() as i32;
        let win_h = (h + pad * 2.0).ceil() as i32;
        let screen_cx = (self.screen.left + self.screen.right) / 2;
        let x = screen_cx - win_w / 2;
        let y = self.screen.top + self.px(TOP_MARGIN) as i32 - pad as i32;

        let need_move = force_show
            || !self.shown
            || (win_w - self.win_w).abs() > 0
            || (win_h - self.win_h).abs() > 0;
        if need_move {
            self.win_w = win_w;
            self.win_h = win_h;
            self.root
                .SetSize(Vector2::new(win_w as f32, win_h as f32))?;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    win_w,
                    win_h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
            }
            self.shown = true;
        }

        let main_x = pad;
        let main_y = pad;
        self.pill_host.SetSize(Vector2::new(w, h))?;
        self.pill_host.SetOffset(Vector3::new(main_x, main_y, 0.0))?;
        self.pill_shape_visual.SetSize(Vector2::new(w, h))?;
        self.pill_geom
            .SetSize(Vector2::new((w - 1.0).max(1.0), (h - 1.0).max(1.0)))?;
        self.pill_geom.SetOffset(Vector2::new(0.5, 0.5))?;
        self.pill_geom.SetCornerRadius(Vector2::new(r, r))?;
        self.pill_clip_geom.SetSize(Vector2::new(w, h))?;
        self.pill_clip_geom.SetCornerRadius(Vector2::new(r, r))?;
        self.pill_content.SetSize(Vector2::new(w, h))?;
        self.pill_content
            .SetOpacity(self.content_alpha.value.clamp(0.0, 1.0))?;

        let stroke = blend_color(ISLAND_RIM, self.rim_accent, self.rim_glow * 0.72);
        self.pill_shape
            .SetStrokeBrush(&self.compositor.CreateColorBrushWithColor(stroke)?)?;

        if sw > 4.0 && self.expanded.is_none() {
            let sr = self.px(COMPACT_RADIUS).min(sw / 2.0).min(h / 2.0);
            self.split_host.SetIsVisible(true)?;
            self.split_host.SetSize(Vector2::new(sw, h))?;
            self.split_host
                .SetOffset(Vector3::new(main_x + w + sg, main_y, 0.0))?;
            self.split_shape_visual.SetSize(Vector2::new(sw, h))?;
            self.split_geom
                .SetSize(Vector2::new((sw - 1.0).max(1.0), (h - 1.0).max(1.0)))?;
            self.split_geom.SetOffset(Vector2::new(0.5, 0.5))?;
            self.split_geom.SetCornerRadius(Vector2::new(sr, sr))?;
            self.split_content.SetSize(Vector2::new(sw, h))?;
            self.split_shape
                .SetStrokeBrush(&self.compositor.CreateColorBrushWithColor(stroke)?)?;
        } else {
            self.split_host.SetIsVisible(false)?;
        }

        self.root
            .SetOpacity(self.opacity_spring.value.clamp(0.0, 1.0))?;
        Ok(())
    }

    fn rebuild_content(&mut self, gfx: &Gfx) -> Result<()> {
        self.pill_content.Children()?.RemoveAll()?;
        self.split_content.Children()?.RemoveAll()?;
        self.eq_bars.clear();
        self.music_progress_geom = None;
        self.music_progress_visual = None;
        self.approval_progress_geom = None;
        self.approval_progress_visual = None;
        self.hits.clear();
        self._labels.clear();

        let (tw, th, _, sw, sg) = self.target_metrics();
        let w = self.px(tw);
        let h = self.px(th);
        let pad = if self.lite() {
            2.0
        } else {
            self.px(SHADOW_PAD)
        };

        if let Some(exp) = self.expanded {
            match exp {
                SlotKind::Approval => self.draw_expanded_approval(gfx, w, h, pad)?,
                SlotKind::Call => self.draw_expanded_call(gfx, w, h, pad)?,
                SlotKind::LockCountdown => self.draw_expanded_lock(gfx, w, h, pad)?,
                SlotKind::Music => self.draw_expanded_music(gfx, w, h, pad)?,
                SlotKind::Agent => self.draw_expanded_agent(gfx, w, h, pad)?,
                SlotKind::Sms => self.draw_expanded_sms(gfx, w, h, pad)?,
                SlotKind::BtPrompt => self.draw_expanded_bt_prompt(gfx, w, h, pad)?,
                SlotKind::Progress => self.draw_expanded_progress(gfx, w, h, pad)?,
                SlotKind::Toast => self.draw_expanded_toast(gfx, w, h, pad)?,
            }
            return Ok(());
        }

        if let Some(primary) = self.primary {
            let children = self.pill_content.Children()?;
            self.draw_compact_slot(gfx, &children, primary, w, h, pad, true)?;
            match primary {
                SlotKind::Sms => {
                    let copy_left = pad + w - self.px(60.0);
                    self.hits.push(HitZone {
                        bounds: (copy_left, pad, pad + w, pad + h),
                        action: HitAction::CopySms,
                    });
                    self.hits.push(HitZone {
                        bounds: (pad, pad, copy_left, pad + h),
                        action: HitAction::Expand(SlotKind::Sms),
                    });
                }
                SlotKind::LockCountdown => {
                    let cancel_left = pad + w - self.px(60.0);
                    self.hits.push(HitZone {
                        bounds: (cancel_left, pad, pad + w, pad + h),
                        action: HitAction::CancelLock,
                    });
                    self.hits.push(HitZone {
                        bounds: (pad, pad, cancel_left, pad + h),
                        action: HitAction::Expand(SlotKind::LockCountdown),
                    });
                }
                _ => {
                    self.hits.push(HitZone {
                        bounds: (pad, pad, pad + w, pad + h),
                        action: HitAction::Expand(primary),
                    });
                }
            }
        }

        if let Some(secondary) = self.secondary
            && sw > 4.0
        {
            let sw_px = self.px(sw);
            let sg_px = self.px(sg);
            let children = self.split_content.Children()?;
            self.draw_compact_slot(gfx, &children, secondary, sw_px, h, pad + w + sg_px, false)?;
            self.hits.push(HitZone {
                bounds: (pad + w + sg_px, pad, pad + w + sg_px + sw_px, pad + h),
                action: HitAction::Expand(secondary),
            });
        }

        Ok(())
    }

    fn draw_compact_slot(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        slot: SlotKind,
        w: f32,
        h: f32,
        _origin_x: f32,
        is_primary: bool,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let scale = self.scale;

        match slot {
            SlotKind::Approval => {
                let Some(approval) = self.approval.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                self.draw_agent_icon(gfx, layers, &approval.tool, left, by, badge)?;
                if !is_primary {
                    return Ok(());
                }
                let pill_w = self.px(52.0);
                let pill_h = self.px(21.0);
                let pill_x = w - self.px(10.0) - pill_w;
                let pill_y = ((h - pill_h) / 2.0).round();
                let max_text = (pill_x - (left + badge + self.px(8.0)) - self.px(8.0)).max(self.px(44.0));
                let lbl = gfx.text_brush_fitted(&approval.title, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &lbl, left + badge + self.px(8.0), (h - lbl.height) / 2.0, 0.98)?;
                self._labels.push(lbl);

                add_rounded_shape(&c, layers, pill_x, pill_y, pill_w, pill_h, pill_h / 2.0, rgba(255, 159, 10, 68), None)?;
                let btn = gfx.ui_text_brush("待审批", scale, 10.5, Weight::Semibold, Ink::Light, None)?;
                self.place_label(layers, &btn, pill_x + (pill_w - btn.width) / 2.0, pill_y + (pill_h - btn.height) / 2.0, 0.98)?;
                self._labels.push(btn);
            }

            SlotKind::Call => {
                let Some(call) = self.call.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                add_rounded_shape(&c, layers, left, by, badge, badge, badge / 2.0, EMERALD, None)?;
                self.draw_fluent_glyph(gfx, layers, '\u{E717}', left, by, badge, Ink::Dark)?;
                if !is_primary {
                    return Ok(());
                }
                let max_text = (w - self.px(104.0)).max(self.px(44.0));
                let lbl = gfx.text_brush_fitted(&call.caller, scale, LABEL, true, Ink::Light, max_text)?;
                self.place_label(layers, &lbl, left + badge + self.px(8.0), (h - lbl.height) / 2.0, 0.98)?;
                self._labels.push(lbl);

                // Mini red/green indicators on the right
                let dot = self.px(20.0);
                let dy = ((h - dot) / 2.0).round();
                add_rounded_shape(&c, layers, w - self.px(11.0) - dot * 2.0 - self.px(6.0), dy, dot, dot, dot / 2.0, CRIMSON, None)?;
                add_rounded_shape(&c, layers, w - self.px(11.0) - dot, dy, dot, dot, dot / 2.0, EMERALD, None)?;
            }

            SlotKind::LockCountdown => {
                let Some(lock) = self.lock_countdown.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                add_rounded_shape(&c, layers, left, by, badge, badge, badge / 2.0, rgba(255, 159, 10, 56), None)?;
                self.draw_tinted_symbol(gfx, layers, symbol::LOCK_W, left + self.px(4.0), by + self.px(4.0), self.px(14.0), AMBER)?;
                if !is_primary {
                    return Ok(());
                }
                let text = format!("即将锁屏 · {}s", lock.seconds_left);
                let max_text = (w - self.px(104.0)).max(self.px(50.0));
                let lbl = gfx.text_brush_fitted(&text, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &lbl, left + badge + self.px(8.0), (h - lbl.height) / 2.0, 0.96)?;
                self._labels.push(lbl);

                let pw = self.px(46.0);
                let ph = self.px(20.0);
                let px_x = w - self.px(10.0) - pw;
                let py = ((h - ph) / 2.0).round();
                add_rounded_shape(&c, layers, px_x, py, pw, ph, ph / 2.0, rgba(255, 255, 255, 32), None)?;
                let btn = gfx.ui_text_brush("取消", scale, 11.0, Weight::Semibold, Ink::Light, None)?;
                self.place_label(layers, &btn, px_x + (pw - btn.width) / 2.0, py + (ph - btn.height) / 2.0, 0.96)?;
                self._labels.push(btn);
            }

            SlotKind::Agent => {
                let Some(agent) = self.agent.clone() else {
                    return Ok(());
                };
                let (r, g, b) = agent.tool.accent_rgb();
                let accent = rgba(r, g, b, 255);
                if agent.state == AgentRunState::Done {
                    // Plump twin-badge pill: `[AI Tool Icon | ✓]` using crisp `symbol::CHECK_W`
                    let badge = self.px(22.0);
                    let by = ((h - badge) / 2.0).round();
                    let inset = if is_primary { by + self.px(2.0) } else { by };
                    self.draw_agent_icon(gfx, layers, &agent.tool, inset, by, badge)?;

                    let div_x = (w / 2.0).round();
                    let div = c.CreateSpriteVisual()?;
                    div.SetSize(Vector2::new(1.0, self.px(14.0)))?;
                    div.SetOffset(Vector3::new(div_x, ((h - self.px(14.0)) / 2.0).round(), 0.0))?;
                    div.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 42))?)?;
                    layers.InsertAtTop(&div)?;

                    let check_x = w - inset - badge;
                    add_rounded_shape(
                        &c,
                        layers,
                        check_x,
                        by,
                        badge,
                        badge,
                        badge / 2.0,
                        rgba(48, 209, 88, 48),
                        Some(rgba(48, 209, 88, 145)),
                    )?;
                    let sym_side = self.px(13.0);
                    self.draw_tinted_symbol(
                        gfx,
                        layers,
                        symbol::CHECK_W,
                        check_x + (badge - sym_side) / 2.0,
                        by + (badge - sym_side) / 2.0,
                        sym_side,
                        EMERALD,
                    )?;
                    return Ok(());
                }

                if !is_primary {
                    let badge = self.px(22.0);
                    self.draw_agent_icon(
                        gfx,
                        layers,
                        &agent.tool,
                        ((w - badge) / 2.0).round(),
                        ((h - badge) / 2.0).round(),
                        badge,
                    )?;
                    return Ok(());
                }

                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = by;
                self.draw_agent_icon(gfx, layers, &agent.tool, left, by, badge)?;

                let status_str = if !agent.title.is_empty() {
                    agent.title.clone()
                } else if agent.state == AgentRunState::Waiting {
                    format!("{} · 等待确认", agent.tool.label())
                } else {
                    format!("{} · 运行中", agent.tool.label())
                };
                let max_text = (w - self.px(66.0)).max(self.px(44.0));
                let label = gfx.text_brush_fitted(&status_str, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &label, left + badge + self.px(8.0), (h - label.height) / 2.0, 0.96)?;
                self._labels.push(label);

                let dot_side = if agent.state == AgentRunState::Waiting {
                    self.px(18.0)
                } else {
                    self.px(8.0)
                };
                let dot_color = if agent.state == AgentRunState::Waiting { AMBER } else { accent };
                add_rounded_shape(
                    &c,
                    layers,
                    w - self.px(12.0) - dot_side,
                    ((h - dot_side) / 2.0).round(),
                    dot_side,
                    dot_side,
                    dot_side / 2.0,
                    dot_color,
                    None,
                )?;
                if agent.state == AgentRunState::Waiting {
                    let bang = gfx.ui_text_brush("!", scale, 11.5, Weight::Bold, Ink::Dark, None)?;
                    self.place_label(
                        layers,
                        &bang,
                        w - self.px(12.0) - dot_side + (dot_side - bang.width) / 2.0,
                        ((h - bang.height) / 2.0).round(),
                        1.0,
                    )?;
                    self._labels.push(bang);
                }
            }

            SlotKind::Music => {
                let Some(track) = self.track.clone() else {
                    return Ok(());
                };
                let art_side = self.px(22.0);
                let art_y = ((h - art_side) / 2.0).round();
                let art_x = if is_primary { art_y } else { ((w - art_side) / 2.0).round() };
                // Pure circle album art concentric with the semicircular island end.
                self.draw_album_art(gfx, layers, &track, art_x, art_y, art_side, art_side / 2.0)?;
                if !is_primary {
                    return Ok(());
                }
                let max_text = (w - self.px(74.0)).max(self.px(44.0));
                let title = gfx.text_brush_fitted(&track.title, scale, LABEL - 0.5, true, Ink::Light, max_text)?;
                self.place_label(layers, &title, art_x + art_side + self.px(8.0), (h - title.height) / 2.0, 0.96)?;
                self._labels.push(title);

                // 4 mini emerald equalizer bars
                let bar_w = self.px(2.5).max(2.0);
                let bar_gap = self.px(2.5).max(2.0);
                let eq_right = w - self.px(13.0);
                let eq_color = if track.playing { EMERALD } else { rgba(255, 255, 255, 115) };
                for i in 0..4 {
                    let bx = eq_right - (4 - i) as f32 * (bar_w + bar_gap);
                    let bh = if track.playing {
                        self.px(5.0 + ((i % 2) as f32) * 5.5)
                    } else {
                        self.px(4.0)
                    };
                    let bar = make_bar_visual(&c, bar_w, bh, eq_color)?;
                    bar.SetOffset(Vector3::new(bx.round(), ((h - bh) / 2.0).round(), 0.0))?;
                    layers.InsertAtTop(&bar)?;
                    self.eq_bars.push(bar);
                }
            }

            SlotKind::Sms => {
                let Some(sms) = self.sms.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                add_rounded_shape(&c, layers, left, by, badge, badge, badge / 2.0, SKY, None)?;
                self.draw_fluent_glyph(gfx, layers, '\u{E8BD}', left, by, badge, Ink::Dark)?;
                if !is_primary {
                    return Ok(());
                }
                let text = format!("{} · {}", sms.sender, sms.code);
                let max_text = (w - self.px(104.0)).max(self.px(50.0));
                let label = gfx.text_brush_fitted(&text, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &label, left + badge + self.px(8.0), (h - label.height) / 2.0, 0.98)?;
                self._labels.push(label);

                let pill_w = self.px(50.0);
                let pill_h = self.px(21.0);
                let pill_x = w - self.px(10.0) - pill_w;
                let pill_y = ((h - pill_h) / 2.0).round();
                let (bg, txt) = if sms.copied {
                    (rgba(48, 209, 88, 66), "已复制")
                } else {
                    (rgba(56, 189, 248, 60), "复制")
                };
                add_rounded_shape(&c, layers, pill_x, pill_y, pill_w, pill_h, pill_h / 2.0, bg, None)?;
                let btn = gfx.ui_text_brush(txt, scale, 10.5, Weight::Semibold, Ink::Light, None)?;
                self.place_label(layers, &btn, pill_x + (pill_w - btn.width) / 2.0, pill_y + (pill_h - btn.height) / 2.0, 0.98)?;
                self._labels.push(btn);
            }

            SlotKind::BtPrompt => {
                let Some(prompt) = self.bt_prompt.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                self.draw_toast_icon(gfx, layers, ToastKind::Bluetooth, left, by, badge)?;
                if !is_primary {
                    return Ok(());
                }
                let text = format!("{} · 支持蓝牙互联", prompt.device_name);
                let max_text = (w - self.px(52.0)).max(self.px(50.0));
                let label = gfx.text_brush_fitted(&text, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &label, left + badge + self.px(8.0), (h - label.height) / 2.0, 0.96)?;
                self._labels.push(label);
            }

            SlotKind::Toast => {
                let Some(toast) = self.toast.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                self.draw_toast_icon(gfx, layers, toast.kind, left, by, badge)?;
                if !is_primary {
                    return Ok(());
                }
                let text = if toast.subtitle.is_empty() {
                    toast.title.clone()
                } else {
                    format!("{} · {}", toast.title, toast.subtitle)
                };
                let max_text = (w - self.px(52.0)).max(self.px(50.0));
                let label = gfx.text_brush_fitted(&text, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &label, left + badge + self.px(8.0), (h - label.height) / 2.0, 0.96)?;
                self._labels.push(label);
            }

            SlotKind::Progress => {
                let Some(prog) = self.progress.clone() else {
                    return Ok(());
                };
                let badge = self.px(22.0);
                let by = ((h - badge) / 2.0).round();
                let left = if is_primary { by } else { ((w - badge) / 2.0).round() };
                if prog.done {
                    add_rounded_shape(&c, layers, left, by, badge, badge, badge / 2.0, rgba(48, 209, 88, 52), None)?;
                    self.draw_tinted_symbol(gfx, layers, symbol::CHECK_W, left + self.px(4.5), by + self.px(4.5), self.px(13.0), EMERALD)?;
                } else {
                    self.draw_toast_icon(gfx, layers, prog.kind, left, by, badge)?;
                }
                if !is_primary {
                    return Ok(());
                }
                let pct = if prog.done {
                    "完成".to_owned()
                } else if prog.fraction >= 0.0 {
                    format!("{}%", (prog.fraction * 100.0).round() as i32)
                } else {
                    "处理中…".to_owned()
                };
                let text = format!("{} · {pct}", prog.title);
                let max_text = (w - self.px(52.0)).max(self.px(50.0));
                let label = gfx.text_brush_fitted(&text, scale, CAPTION, true, Ink::Light, max_text)?;
                self.place_label(layers, &label, left + badge + self.px(8.0), (h - label.height) / 2.0, 0.96)?;
                self._labels.push(label);
            }
        }
        Ok(())
    }

    /// Interactive human-in-the-loop approval card for MCP Agent actions.
    fn draw_expanded_approval(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(approval) = self.approval.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let inset_x = self.px(24.0);
        let top_y = self.px(22.0);
        let badge = self.px(40.0);
        self.draw_agent_icon(gfx, &layers, &approval.tool, inset_x, top_y, badge)?;

        let chip_w = self.px(74.0);
        let chip_h = self.px(22.0);
        let chip_x = w - inset_x - chip_w;
        add_rounded_shape(&c, &layers, chip_x, top_y + self.px(2.0), chip_w, chip_h, chip_h / 2.0, rgba(255, 159, 10, 58), Some(rgba(255, 159, 10, 140)))?;
        let cl = gfx.ui_text_brush("需要审批", scale, 10.5, Weight::Semibold, Ink::Light, None)?;
        self.place_label(&layers, &cl, chip_x + (chip_w - cl.width) / 2.0, top_y + self.px(2.0) + (chip_h - cl.height) / 2.0, 0.98)?;
        self._labels.push(cl);

        let tx = inset_x + badge + self.px(12.0);
        let tw = (chip_x - tx - self.px(10.0)).max(self.px(80.0));
        let title = gfx.text_brush_fitted(&approval.title, scale, STRONG, true, Ink::Light, tw)?;
        self.place_label(&layers, &title, tx, top_y, 0.98)?;
        self._labels.push(title);

        let detail_text = if approval.detail.trim().is_empty() {
            format!("{} 请求执行受保护操作", approval.tool.label())
        } else {
            approval.detail.clone()
        };
        let sub = gfx.text_brush_fitted(&detail_text, scale, CAPTION, false, Ink::Light, w - tx - inset_x)?;
        self.place_label(&layers, &sub, tx, top_y + self.px(23.0), 0.68)?;
        self._labels.push(sub);

        // Smooth zero-alloc live countdown bar above action row
        let rem = approval.expires_at.saturating_duration_since(Instant::now()).as_secs_f32();
        let frac = (rem / (approval.total_secs.max(1) as f32)).clamp(0.0, 1.0);
        let bar_w = w - inset_x * 2.0;
        let bar_y = self.px(78.0);
        let bar_h = self.px(3.0);
        add_rounded_shape(&c, &layers, inset_x, bar_y, bar_w, bar_h, bar_h / 2.0, rgba(255, 255, 255, 24), None)?;
        let init_w = (bar_w * frac).max(bar_h).min(bar_w);
        let fill_geom = c.CreateRoundedRectangleGeometry()?;
        fill_geom.SetSize(Vector2::new(init_w, bar_h))?;
        fill_geom.SetCornerRadius(Vector2::new(bar_h / 2.0, bar_h / 2.0))?;
        let fill_shape = c.CreateSpriteShapeWithGeometry(&fill_geom)?;
        fill_shape.SetFillBrush(&c.CreateColorBrushWithColor(AMBER)?)?;
        let fill_visual = c.CreateShapeVisual()?;
        fill_visual.SetSize(Vector2::new(init_w.max(1.0), bar_h))?;
        fill_visual.SetOffset(Vector3::new(inset_x, bar_y, 0.0))?;
        fill_visual.Shapes()?.Append(&fill_shape)?;
        layers.InsertAtTop(&fill_visual)?;
        self.approval_progress_geom = Some(fill_geom);
        self.approval_progress_visual = Some(fill_visual);
        self.approval_progress_rail = (inset_x, bar_y, bar_w, bar_h);

        let btn_h = self.px(32.0);
        let btn_y = h - self.px(20.0) - btn_h;
        let mut cx = inset_x;
        cx = self.add_action_pill(
            gfx,
            &layers,
            pad,
            cx,
            btn_y,
            btn_h,
            "允许执行",
            EMERALD,
            Ink::Dark,
            HitAction::ApproveAgent,
        )?;
        cx += self.px(10.0);
        let _ = self.add_action_pill(
            gfx,
            &layers,
            pad,
            cx,
            btn_y,
            btn_h,
            "拒绝",
            rgba(255, 69, 58, 62),
            Ink::Light,
            HitAction::RejectAgent,
        )?;
        Ok(())
    }

    /// Apple 3-tier golden-ratio expanded music card (unchanged inner content
    /// floating inside a slightly roomier obsidian backdrop).
    fn draw_expanded_music(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(track) = self.track.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        // Top row: 62x62 album art + Title/Artist + live emerald EQ visualizer
        let art_side = self.px(62.0);
        let art_x = self.px(24.0);
        let art_y = self.px(24.0);
        self.draw_album_art(gfx, &layers, &track, art_x, art_y, art_side, self.px(15.0))?;

        let text_x = art_x + art_side + self.px(14.0);
        let text_w = (w - text_x - self.px(52.0)).max(self.px(80.0));
        let title = gfx.text_brush_fitted(&track.title, scale, STRONG + 1.0, true, Ink::Light, text_w)?;
        self.place_label(&layers, &title, text_x, self.px(31.0), 0.98)?;
        self._labels.push(title);

        let artist_str = if track.artist.is_empty() {
            "正在播放"
        } else {
            &track.artist
        };
        let artist = gfx.text_brush_fitted(artist_str, scale, CAPTION + 0.5, false, Ink::Light, text_w)?;
        self.place_label(&layers, &artist, text_x, self.px(55.0), 0.62)?;
        self._labels.push(artist);

        // Right-aligned live 4-bar emerald EQ in top row
        let bar_w = self.px(3.0).max(2.0);
        let bar_gap = self.px(3.0).max(2.0);
        let eq_right = w - self.px(24.0);
        let eq_color = if track.playing { EMERALD } else { rgba(255, 255, 255, 90) };
        for i in 0..4 {
            let bx = eq_right - (4 - i) as f32 * (bar_w + bar_gap);
            let bh = if track.playing {
                self.px(6.0 + ((i % 2) as f32) * 8.0)
            } else {
                self.px(4.0)
            };
            let bar = make_bar_visual(&c, bar_w, bh, eq_color)?;
            bar.SetOffset(Vector3::new(bx.round(), (self.px(55.0) - bh / 2.0).round(), 0.0))?;
            layers.InsertAtTop(&bar)?;
            self.eq_bars.push(bar);
        }

        // Show the progress rail ONLY when the player reports a real SMTC
        // timeline (`duration > 0`). Players like desktop NetEase Cloud Music
        // publish `StartTime = EndTime = 0`, so omit the rail cleanly instead
        // of faking progress.
        if let Some(frac) = track.progress_fraction(Instant::now()) {
            let rail_x = self.px(26.0);
            let rail_w = w - self.px(52.0);
            let rail_y = self.px(99.0);
            let rail_h = self.px(4.0);
            add_rounded_shape(&c, &layers, rail_x, rail_y, rail_w, rail_h, rail_h / 2.0, rgba(255, 255, 255, 30), None)?;
            let init_w = if frac > 0.001 {
                (rail_w * frac).max(rail_h).min(rail_w)
            } else {
                0.0
            };
            let fill_color = if track.playing {
                rgba(255, 255, 255, 200)
            } else {
                rgba(255, 255, 255, 115)
            };
            let fill_geom = c.CreateRoundedRectangleGeometry()?;
            fill_geom.SetSize(Vector2::new(init_w, rail_h))?;
            fill_geom.SetCornerRadius(Vector2::new(rail_h / 2.0, rail_h / 2.0))?;
            let fill_shape = c.CreateSpriteShapeWithGeometry(&fill_geom)?;
            fill_shape.SetFillBrush(&c.CreateColorBrushWithColor(fill_color)?)?;
            let fill_visual = c.CreateShapeVisual()?;
            fill_visual.SetSize(Vector2::new(init_w.max(1.0), rail_h))?;
            fill_visual.SetOffset(Vector3::new(rail_x, rail_y, 0.0))?;
            fill_visual.Shapes()?.Append(&fill_shape)?;
            layers.InsertAtTop(&fill_visual)?;
            self.music_progress_geom = Some(fill_geom);
            self.music_progress_visual = Some(fill_visual);
            self.music_progress_rail = (rail_x, rail_y, rail_w, rail_h);
        }

        // Bottom centered Apple transport controls — clean icon-only glyphs (no circle backdrop)
        let btn_size = self.px(38.0);
        let btn_y = h - self.px(18.0) - btn_size;
        let gap = self.px(24.0);
        let total_ctrl_w = btn_size * 3.0 + gap * 2.0;
        let start_x = ((w - total_ctrl_w) / 2.0).round();

        let play_sym = if track.playing {
            symbol::PAUSE_FILL_W
        } else {
            symbol::PLAY_FILL_W
        };
        let buttons: [(&'static [u8], f32, HitAction, bool); 3] = [
            (symbol::SKIP_PREV_FILL_W, 22.0, HitAction::MusicPrev, track.previous),
            (play_sym, 26.0, HitAction::MusicToggle, track.toggle),
            (symbol::SKIP_NEXT_FILL_W, 22.0, HitAction::MusicNext, track.next),
        ];
        for (i, (sym_bytes, icon_pt, action, enabled)) in buttons.into_iter().enumerate() {
            let bx = start_x + i as f32 * (btn_size + gap);
            let icon_px = self.px(icon_pt);
            let brush = gfx.symbol_brush(sym_bytes, icon_px.max(16.0) as u32)?;
            let v = c.CreateSpriteVisual()?;
            v.SetSize(Vector2::new(brush.width, brush.height))?;
            v.SetOffset(Vector3::new(
                (bx + (btn_size - brush.width) / 2.0).round(),
                (btn_y + (btn_size - brush.height) / 2.0).round(),
                0.0,
            ))?;
            v.SetBrush(&brush.brush)?;
            if !enabled {
                v.SetOpacity(0.32)?;
            }
            layers.InsertAtTop(&v)?;
            self._labels.push(brush);
            if enabled {
                self.hits.push(HitZone {
                    bounds: (pad + bx, pad + btn_y, pad + bx + btn_size, pad + btn_y + btn_size),
                    action,
                });
            }
        }
        Ok(())
    }

    fn draw_expanded_call(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(call) = self.call.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let badge = self.px(44.0);
        let bx = self.px(20.0);
        let by = self.px(18.0);
        add_rounded_shape(&c, &layers, bx, by, badge, badge, badge / 2.0, rgba(48, 209, 88, 48), Some(rgba(48, 209, 88, 150)))?;
        self.draw_fluent_glyph(gfx, &layers, '\u{E717}', bx, by, badge, Ink::Light)?;

        let tx = bx + badge + self.px(14.0);
        let tw = (w - tx - self.px(20.0)).max(self.px(80.0));
        let title = gfx.text_brush_fitted(&call.caller, scale, STRONG + 2.0, true, Ink::Light, tw)?;
        self.place_label(&layers, &title, tx, self.px(19.0), 0.98)?;
        self._labels.push(title);

        let sub_text = if call.number.is_empty() {
            "手机来电提醒".to_owned()
        } else {
            format!("{} · 手机来电", call.number)
        };
        let sub = gfx.text_brush_fitted(&sub_text, scale, CAPTION, false, Ink::Light, tw)?;
        self.place_label(&layers, &sub, tx, self.px(44.0), 0.66)?;
        self._labels.push(sub);

        let btn_h = self.px(34.0);
        let btn_y = h - self.px(18.0) - btn_h;
        let mut cx = self.px(20.0);
        cx = self.add_action_pill(gfx, &layers, pad, cx, btn_y, btn_h, "接听", EMERALD, Ink::Dark, HitAction::CallAnswer)?;
        cx += self.px(10.0);
        cx = self.add_action_pill(
            gfx,
            &layers,
            pad,
            cx,
            btn_y,
            btn_h,
            if call.muted { "已静音" } else { "静音" },
            rgba(255, 255, 255, 28),
            Ink::Light,
            HitAction::CallMute,
        )?;
        cx += self.px(10.0);
        let _ = self.add_action_pill(gfx, &layers, pad, cx, btn_y, btn_h, "挂断", CRIMSON, Ink::Light, HitAction::CallReject)?;
        Ok(())
    }

    fn draw_expanded_lock(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(lock) = self.lock_countdown.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let badge = self.px(38.0);
        add_rounded_shape(&c, &layers, self.px(18.0), self.px(16.0), badge, badge, badge / 2.0, rgba(255, 159, 10, 52), None)?;
        self.draw_tinted_symbol(gfx, &layers, symbol::LOCK_W, self.px(26.0), self.px(24.0), self.px(22.0), AMBER)?;

        let tx = self.px(68.0);
        let title_str = format!("{} 秒后自动锁屏", lock.seconds_left);
        let title = gfx.text_brush_fitted(&title_str, scale, STRONG, true, Ink::Light, w - tx - self.px(18.0))?;
        self.place_label(&layers, &title, tx, self.px(17.0), 0.98)?;
        self._labels.push(title);

        let sub_str = if lock.device_name.is_empty() {
            "蓝牙近场设备已离开工位".to_owned()
        } else {
            format!("{} 已离开范围", lock.device_name)
        };
        let sub = gfx.text_brush_fitted(&sub_str, scale, CAPTION, false, Ink::Light, w - tx - self.px(18.0))?;
        self.place_label(&layers, &sub, tx, self.px(39.0), 0.66)?;
        self._labels.push(sub);

        let btn_h = self.px(30.0);
        let btn_y = h - self.px(16.0) - btn_h;
        let _ = self.add_action_pill(gfx, &layers, pad, self.px(18.0), btn_y, btn_h, "取消本次自动锁屏", rgba(255, 255, 255, 236), Ink::Dark, HitAction::CancelLock)?;
        Ok(())
    }

    fn draw_expanded_agent(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(agent) = self.agent.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;
        let (r, g, b) = agent.tool.accent_rgb();

        let badge = self.px(40.0);
        let bx = self.px(18.0);
        let by = self.px(16.0);
        self.draw_agent_icon(gfx, &layers, &agent.tool, bx, by, badge)?;

        let tx = bx + badge + self.px(12.0);
        let tw = (w - tx - self.px(94.0)).max(self.px(80.0));
        let heading = if agent.title.is_empty() {
            agent.tool.label().to_owned()
        } else {
            agent.title.clone()
        };
        let title = gfx.text_brush_fitted(&heading, scale, STRONG, true, Ink::Light, tw)?;
        self.place_label(&layers, &title, tx, self.px(16.0), 0.98)?;
        self._labels.push(title);

        let sub = if !agent.subtitle.is_empty() {
            agent.subtitle.clone()
        } else {
            agent.tool.label().to_owned()
        };
        let sub_lbl = gfx.text_brush_fitted(&sub, scale, CAPTION, false, Ink::Light, tw)?;
        self.place_label(&layers, &sub_lbl, tx, self.px(39.0), 0.65)?;
        self._labels.push(sub_lbl);

        // Status chip top-right
        let (chip_bg, chip_txt) = match agent.state {
            AgentRunState::Running => (rgba(r, g, b, 58), "运行中"),
            AgentRunState::Waiting => (rgba(255, 159, 10, 62), "等待审批"),
            AgentRunState::Done => (rgba(48, 209, 88, 62), "已完成"),
            AgentRunState::Clear => (rgba(255, 255, 255, 28), "空闲"),
        };
        let chip_w = self.px(72.0);
        let chip_h = self.px(24.0);
        let chip_x = w - self.px(18.0) - chip_w;
        add_rounded_shape(&c, &layers, chip_x, self.px(18.0), chip_w, chip_h, chip_h / 2.0, chip_bg, None)?;
        let cl = gfx.ui_text_brush(chip_txt, scale, 11.0, Weight::Semibold, Ink::Light, None)?;
        self.place_label(
            &layers,
            &cl,
            chip_x + (chip_w - cl.width) / 2.0,
            self.px(18.0) + (chip_h - cl.height) / 2.0,
            0.96,
        )?;
        self._labels.push(cl);

        // Action pills row
        let btn_h = self.px(30.0);
        let btn_y = self.px(72.0);
        let mut cur_x = self.px(18.0);

        cur_x = self.add_action_pill(
            gfx,
            &layers,
            pad,
            cur_x,
            btn_y,
            btn_h,
            "切回窗口",
            rgba(255, 255, 255, 238),
            Ink::Dark,
            HitAction::FocusAgent,
        )?;

        if agent.artifact_path.is_some() && PHONE_SYNC_ENABLED.load(Ordering::Acquire) {
            cur_x += self.px(8.0);
            cur_x = self.add_action_pill(
                gfx,
                &layers,
                pad,
                cur_x,
                btn_y,
                btn_h,
                "扫码传手机",
                rgba(56, 189, 248, 60),
                Ink::Light,
                HitAction::SendArtifactToPhone,
            )?;
        }

        cur_x += self.px(8.0);
        let _ = self.add_action_pill(
            gfx,
            &layers,
            pad,
            cur_x,
            btn_y,
            btn_h,
            "已读关闭",
            rgba(255, 255, 255, 24),
            Ink::Light,
            HitAction::DismissAgent,
        )?;

        // Unified multi-provider AI quota cards (5h + Weekly split, smart auto-sync)
        let active = usage::active_providers();
        if active.any()
            && let Some(mon) = &self.usage
        {
            let snap = mon.snapshot();
            let refreshing = mon.is_refreshing();
            let div = c.CreateSpriteVisual()?;
            div.SetSize(Vector2::new(w - self.px(36.0), 1.0))?;
            div.SetOffset(Vector3::new(self.px(18.0), self.px(112.0), 0.0))?;
            div.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 20))?)?;
            layers.InsertAtTop(&div)?;

            let hdr = gfx.ui_text_brush("AI 额度", scale, 11.0, Weight::Semibold, Ink::Light, None)?;
            self.place_label(&layers, &hdr, self.px(18.0), self.px(120.0), 0.62)?;
            self._labels.push(hdr);

            let active_list: Vec<Provider> = Provider::ALL
                .into_iter()
                .filter(|p| active.has(*p))
                .collect();
            let newest_age = active_list
                .iter()
                .filter_map(|p| snap.get(*p).age_minutes())
                .min();
            let sync_text = if refreshing {
                "自动同步中…".to_owned()
            } else {
                match newest_age {
                    Some(0) => "自动同步 · 刚刚".to_owned(),
                    Some(m) => format!("自动同步 · {m} 分钟前"),
                    None => "自动同步".to_owned(),
                }
            };
            let sync_lbl = gfx.ui_text_brush(&sync_text, scale, 10.0, Weight::Regular, Ink::Light, None)?;
            self.place_label(
                &layers,
                &sync_lbl,
                w - self.px(18.0) - sync_lbl.width,
                self.px(121.0),
                0.42,
            )?;
            self._labels.push(sync_lbl);

            let card_x = self.px(18.0);
            let card_w = w - self.px(36.0);
            let card_r = self.px(10.0);
            let mut cur_y = self.px(140.0);

            for provider in &active_list {
                let u = snap.get(*provider);
                let rows: Vec<&usage::Window> = u.windows.iter().take(2).collect();
                let card_h = if rows.len() >= 2 {
                    self.px(74.0)
                } else {
                    self.px(54.0)
                };
                if cur_y + card_h > h - self.px(6.0) {
                    break;
                }

                // Sleek elevated dark surface card
                add_rounded_shape(
                    &c,
                    &layers,
                    card_x,
                    cur_y,
                    card_w,
                    card_h,
                    card_r,
                    rgba(255, 255, 255, 16),
                    Some(rgba(255, 255, 255, 24)),
                )?;

                // Card top row: circular-clipped provider mark + name + reset/status
                let icon_side = self.px(16.0);
                let icon_x = card_x + self.px(11.0);
                let icon_y = cur_y + self.px(9.0);
                self.draw_provider_icon(gfx, &layers, *provider, icon_x, icon_y, icon_side)?;

                let name_lbl = gfx.ui_text_brush(
                    provider.name(),
                    scale,
                    11.5,
                    Weight::Semibold,
                    Ink::Light,
                    None,
                )?;
                self.place_label(
                    &layers,
                    &name_lbl,
                    icon_x + icon_side + self.px(7.0),
                    cur_y + self.px(8.5),
                    0.95,
                )?;
                self._labels.push(name_lbl);

                let right_hint = if let Some(reset) = rows
                    .first()
                    .and_then(|win| win.reset_countdown_zh())
                {
                    Some(reset)
                } else {
                    match u.state {
                        usage::State::Loading => Some("获取中…".to_owned()),
                        usage::State::SignIn => Some("未登录".to_owned()),
                        usage::State::Unavailable if rows.is_empty() => Some("暂不可用".to_owned()),
                        _ => None,
                    }
                };
                if let Some(hint) = right_hint {
                    let hl = gfx.ui_text_brush(&hint, scale, 10.0, Weight::Regular, Ink::Light, None)?;
                    self.place_label(
                        &layers,
                        &hl,
                        card_x + card_w - self.px(11.0) - hl.width,
                        cur_y + self.px(10.0),
                        0.48,
                    )?;
                    self._labels.push(hl);
                }

                // Quota metric rows: separate 5-hour & weekly bars (full width!)
                let row_left = card_x + self.px(11.0);
                let row_right = card_x + card_w - self.px(11.0);
                let label_col = self.px(44.0);
                let pct_col = self.px(34.0);
                let bar_x = row_left + label_col + self.px(6.0);
                let bar_w = (row_right - pct_col - self.px(8.0) - bar_x).max(self.px(48.0));
                let bar_h = self.px(5.0);

                if rows.is_empty() {
                    let bar_y = cur_y + self.px(36.0);
                    let empty_lbl = gfx.ui_text_brush("额度", scale, 10.5, Weight::Medium, Ink::Light, None)?;
                    self.place_label(&layers, &empty_lbl, row_left, cur_y + self.px(31.0), 0.56)?;
                    self._labels.push(empty_lbl);
                    add_rounded_shape(
                        &c,
                        &layers,
                        bar_x,
                        bar_y,
                        bar_w,
                        bar_h,
                        bar_h / 2.0,
                        rgba(255, 255, 255, 28),
                        None,
                    )?;
                    let dash = gfx.ui_text_brush("—", scale, 10.5, Weight::Semibold, Ink::Light, None)?;
                    self.place_label(&layers, &dash, row_right - dash.width, cur_y + self.px(31.0), 0.50)?;
                    self._labels.push(dash);
                } else {
                    for (idx, win) in rows.iter().enumerate() {
                        let ry = cur_y + self.px(31.0) + idx as f32 * self.px(20.0);
                        let lbl_str = win.zh_label();
                        let wl = gfx.text_brush_fitted(
                            &lbl_str,
                            scale,
                            10.5,
                            false,
                            Ink::Light,
                            label_col,
                        )?;
                        self.place_label(&layers, &wl, row_left, ry, 0.70)?;
                        self._labels.push(wl);

                        let bar_y = ry + self.px(5.0);
                        add_rounded_shape(
                            &c,
                            &layers,
                            bar_x,
                            bar_y,
                            bar_w,
                            bar_h,
                            bar_h / 2.0,
                            rgba(255, 255, 255, 30),
                            None,
                        )?;
                        let p = win.used_percent.min(100);
                        if p > 0 {
                            let fill_w = (bar_w * f32::from(p) / 100.0).max(bar_h).min(bar_w);
                            let bar_col = if p >= 90 {
                                CRIMSON
                            } else if p >= 75 {
                                AMBER
                            } else if p >= 50 {
                                SKY
                            } else {
                                EMERALD
                            };
                            add_rounded_shape(
                                &c,
                                &layers,
                                bar_x,
                                bar_y,
                                fill_w,
                                bar_h,
                                bar_h / 2.0,
                                bar_col,
                                None,
                            )?;
                        }
                        let pct_txt = format!("{p}%");
                        let pl = gfx.ui_text_brush(&pct_txt, scale, 10.5, Weight::Semibold, Ink::Light, None)?;
                        self.place_label(&layers, &pl, row_right - pl.width, ry, 0.92)?;
                        self._labels.push(pl);
                    }
                }
                cur_y += card_h + self.px(8.0);
            }
        }
        Ok(())
    }

    /// Computes exact logical height needed for the expanded AI quota section.
    fn usage_section_height(&self) -> f32 {
        let active = usage::active_providers();
        if !active.any() {
            return 0.0;
        }
        let Some(mon) = &self.usage else {
            return 0.0;
        };
        let snap = mon.snapshot();
        let mut h = 34.0; // divider + header row
        for provider in Provider::ALL {
            if !active.has(provider) {
                continue;
            }
            let win_count = snap.get(provider).windows.len().min(2);
            h += if win_count >= 2 { 74.0 } else { 54.0 } + 8.0;
        }
        h + 6.0
    }

    /// Draws a provider's icon clipped strictly to a circle (no disc backdrop).
    fn draw_provider_icon(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        provider: Provider,
        x: f32,
        y: f32,
        side: f32,
    ) -> Result<()> {
        let tool = match provider {
            Provider::Claude => AgentTool::ClaudeCode,
            Provider::Codex => AgentTool::Codex,
            Provider::OpenCode => AgentTool::OpenCode,
            Provider::Gemini => AgentTool::Antigravity,
            Provider::Antigravity => AgentTool::Antigravity,
            Provider::WorkBuddy => AgentTool::WorkBuddy,
        };
        self.draw_agent_icon(gfx, layers, &tool, x, y, side)
    }

    fn draw_expanded_sms(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(sms) = self.sms.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let badge = self.px(40.0);
        add_rounded_shape(&c, &layers, self.px(24.0), self.px(22.0), badge, badge, badge / 2.0, SKY, None)?;
        self.draw_fluent_glyph(gfx, &layers, '\u{E8BD}', self.px(24.0), self.px(22.0), badge, Ink::Dark)?;

        let tx = self.px(76.0);
        let code_lbl = gfx.ui_text_brush(&sms.code, scale, 24.0, Weight::Bold, Ink::Light, None)?;
        self.place_label(&layers, &code_lbl, tx, self.px(17.0), 1.0)?;
        self._labels.push(code_lbl);

        let sub = if sms.preview.is_empty() {
            format!("{} · 短信验证码", sms.sender)
        } else {
            format!("{} · {}", sms.sender, sms.preview)
        };
        let sub_lbl = gfx.text_brush_fitted(&sub, scale, CAPTION, false, Ink::Light, w - tx - self.px(24.0))?;
        self.place_label(&layers, &sub_lbl, tx, self.px(49.0), 0.68)?;
        self._labels.push(sub_lbl);

        let btn_h = self.px(32.0);
        let btn_y = h - self.px(22.0) - btn_h;
        let next_x = self.add_action_pill(
            gfx,
            &layers,
            pad,
            self.px(24.0),
            btn_y,
            btn_h,
            if sms.copied { "已复制到剪贴板" } else { "复制验证码" },
            if sms.copied { rgba(48, 209, 88, 72) } else { EMERALD },
            if sms.copied { Ink::Light } else { Ink::Dark },
            HitAction::CopySms,
        )?;
        let _ = self.add_action_pill(
            gfx,
            &layers,
            pad,
            next_x + self.px(10.0),
            btn_y,
            btn_h,
            "关闭",
            rgba(255, 255, 255, 24),
            Ink::Light,
            HitAction::DismissSms,
        )?;
        Ok(())
    }

    fn draw_expanded_progress(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(prog) = self.progress.clone() else {
            return Ok(());
        };
        let c = self.compositor.clone();
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let badge = self.px(36.0);
        if prog.done {
            add_rounded_shape(&c, &layers, self.px(18.0), self.px(18.0), badge, badge, badge / 2.0, rgba(48, 209, 88, 52), None)?;
            self.draw_tinted_symbol(gfx, &layers, symbol::CHECK_W, self.px(26.0), self.px(26.0), self.px(20.0), EMERALD)?;
        } else {
            self.draw_toast_icon(gfx, &layers, prog.kind, self.px(18.0), self.px(18.0), badge)?;
        }

        let tx = self.px(66.0);
        let title = gfx.text_brush_fitted(&prog.title, scale, BODY, true, Ink::Light, w - tx - self.px(18.0))?;
        self.place_label(&layers, &title, tx, self.px(18.0), 0.96)?;
        self._labels.push(title);

        if !prog.subtitle.is_empty() {
            let sub = gfx.text_brush_fitted(&prog.subtitle, scale, CAPTION, false, Ink::Light, w - tx - self.px(18.0))?;
            self.place_label(&layers, &sub, tx, self.px(40.0), 0.65)?;
            self._labels.push(sub);
        }

        let bar_x = self.px(18.0);
        let bar_w = w - self.px(36.0);
        let bar_y = h - self.px(26.0);
        let bar_h = self.px(6.0);
        add_rounded_shape(&c, &layers, bar_x, bar_y, bar_w, bar_h, bar_h / 2.0, rgba(255, 255, 255, 32), None)?;
        let fill_frac = if prog.done { 1.0 } else { prog.fraction.clamp(0.08, 1.0) };
        add_rounded_shape(
            &c,
            &layers,
            bar_x,
            bar_y,
            (bar_w * fill_frac).max(bar_h),
            bar_h,
            bar_h / 2.0,
            if prog.done { EMERALD } else { SKY },
            None,
        )?;
        self.hits.push(HitZone {
            bounds: (pad, pad, pad + w, pad + h),
            action: HitAction::Collapse,
        });
        Ok(())
    }

    fn draw_expanded_bt_prompt(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(prompt) = self.bt_prompt.clone() else {
            return Ok(());
        };
        let layers = self.pill_content.Children()?;
        let scale = self.scale;

        let badge = self.px(38.0);
        self.draw_toast_icon(gfx, &layers, ToastKind::Bluetooth, self.px(20.0), self.px(18.0), badge)?;

        let tx = self.px(70.0);
        let title_str = format!("已连接 {}", prompt.device_name);
        let title = gfx.text_brush_fitted(&title_str, scale, STRONG, true, Ink::Light, w - tx - self.px(20.0))?;
        self.place_label(&layers, &title, tx, self.px(18.0), 0.98)?;
        self._labels.push(title);

        let sub = gfx.text_brush_fitted(
            "支持 Winova 蓝牙来电、验证码与通知互联",
            scale,
            CAPTION,
            false,
            Ink::Light,
            w - tx - self.px(20.0),
        )?;
        self.place_label(&layers, &sub, tx, self.px(42.0), 0.68)?;
        self._labels.push(sub);

        let btn_h = self.px(32.0);
        let btn_y = h - self.px(18.0) - btn_h;
        let next_x = self.add_action_pill(
            gfx,
            &layers,
            pad,
            self.px(20.0),
            btn_y,
            btn_h,
            "查看详情",
            rgba(255, 255, 255, 238),
            Ink::Dark,
            HitAction::OpenBtFeatureSettings,
        )?;
        let _ = self.add_action_pill(
            gfx,
            &layers,
            pad,
            next_x + self.px(10.0),
            btn_y,
            btn_h,
            "不再提示",
            rgba(255, 255, 255, 24),
            Ink::Light,
            HitAction::DismissBtPrompt,
        )?;
        Ok(())
    }

    fn draw_expanded_toast(&mut self, gfx: &Gfx, w: f32, h: f32, pad: f32) -> Result<()> {
        let Some(toast) = self.toast.clone() else {
            return Ok(());
        };
        let layers = self.pill_content.Children()?;
        let scale = self.scale;
        let badge = self.px(36.0);
        self.draw_toast_icon(gfx, &layers, toast.kind, self.px(18.0), ((h - badge) / 2.0).round(), badge)?;
        let tx = self.px(66.0);
        let title = gfx.text_brush_fitted(&toast.title, scale, BODY, true, Ink::Light, w - tx - self.px(18.0))?;
        self.place_label(&layers, &title, tx, self.px(22.0), 0.96)?;
        self._labels.push(title);
        if !toast.subtitle.is_empty() {
            let sub = gfx.text_brush_fitted(&toast.subtitle, scale, CAPTION, false, Ink::Light, w - tx - self.px(18.0))?;
            self.place_label(&layers, &sub, tx, self.px(44.0), 0.66)?;
            self._labels.push(sub);
        }
        self.hits.push(HitZone {
            bounds: (pad, pad, pad + w, pad + h),
            action: HitAction::Collapse,
        });
        Ok(())
    }

    /// Renders crisp monochrome vector symbols from `crate::symbols` (zero Emoji!).
    fn draw_toast_icon(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        kind: ToastKind,
        x: f32,
        y: f32,
        side: f32,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let (bg, tint, sym): (Color, Color, Option<&'static [u8]>) = match kind {
            ToastKind::Bluetooth => (rgba(56, 189, 248, 48), SKY, Some(symbol::BLUETOOTH_W)),
            ToastKind::Focus => (rgba(168, 85, 247, 52), rgba(192, 132, 252, 255), Some(symbol::MOON_W)),
            ToastKind::Drop => (rgba(56, 189, 248, 48), SKY, Some(symbol::SHARE_W)),
            ToastKind::Clipboard => (rgba(48, 209, 88, 48), EMERALD, Some(symbol::CHECK_W)),
            ToastKind::Ai => (rgba(48, 209, 88, 48), EMERALD, Some(symbol::CHECK_W)),
            ToastKind::Lock => (rgba(255, 159, 10, 52), AMBER, Some(symbol::LOCK_W)),
            ToastKind::Sms | ToastKind::Call | ToastKind::Info => (rgba(56, 189, 248, 48), SKY, None),
        };
        add_rounded_shape(&c, layers, x, y, side, side, side / 2.0, bg, None)?;
        if let Some(bytes) = sym {
            let inset = (side * 0.22).round();
            let icon_side = (side - inset * 2.0).max(10.0);
            self.draw_tinted_symbol(gfx, layers, bytes, x + inset, y + inset, icon_side, tint)?;
        } else {
            let ch = match kind {
                ToastKind::Sms => '\u{E8BD}',
                ToastKind::Call => '\u{E717}',
                _ => '\u{E946}',
            };
            self.draw_fluent_glyph(gfx, layers, ch, x, y, side, Ink::Light)?;
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_tinted_symbol(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        sym_bytes: &'static [u8],
        x: f32,
        y: f32,
        side: f32,
        tint: Color,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let brush = gfx.symbol_brush(sym_bytes, side.max(12.0).round() as u32)?;
        let masked = c.CreateMaskBrush()?;
        masked.SetMask(&brush.brush)?;
        masked.SetSource(&c.CreateColorBrushWithColor(tint)?)?;
        let v = c.CreateSpriteVisual()?;
        v.SetSize(Vector2::new(brush.width, brush.height))?;
        v.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        v.SetBrush(&masked)?;
        layers.InsertAtTop(&v)?;
        self._labels.push(brush);
        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_fluent_glyph(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        glyph: char,
        x: f32,
        y: f32,
        box_side: f32,
        ink: Ink,
    ) -> Result<()> {
        let g = gfx.glyph_brush(&[(glyph, 1.0)], self.scale * (box_side / self.px(28.0)).clamp(0.65, 1.15), ink)?;
        self.place_label(
            layers,
            &g,
            x + (box_side - g.width) / 2.0,
            y + (box_side - g.height) / 2.0,
            0.98,
        )?;
        self._labels.push(g);
        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn add_action_pill(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        pad: f32,
        x: f32,
        y: f32,
        h: f32,
        text: &str,
        bg: Color,
        ink: Ink,
        action: HitAction,
    ) -> Result<f32> {
        let label = gfx.ui_text_brush(text, self.scale, LABEL - 0.5, Weight::Semibold, ink, None)?;
        let w = (label.width + self.px(24.0)).max(self.px(64.0));
        add_rounded_shape(&self.compositor, layers, x, y, w, h, h / 2.0, bg, None)?;
        self.place_label(layers, &label, x + (w - label.width) / 2.0, y + (h - label.height) / 2.0, 0.98)?;
        self._labels.push(label);
        self.hits.push(HitZone {
            bounds: (pad + x, pad + y, pad + x + w, pad + y + h),
            action,
        });
        Ok(x + w)
    }

    /// Draws each AI tool's crisp brand icon inside a pure circular mask with
    /// NO colored circle disc backdrop: freeform transparent marks (Antigravity,
    /// Claude, Codex, OpenCode) float cleanly on the black island, while
    /// full-bleed square icons (WorkBuddy) are naturally clipped into a circle.
    fn draw_agent_icon(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        tool: &AgentTool,
        x: f32,
        y: f32,
        side: f32,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let host = c.CreateContainerVisual()?;
        host.SetSize(Vector2::new(side, side))?;
        host.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        let clip_geom = c.CreateRoundedRectangleGeometry()?;
        clip_geom.SetSize(Vector2::new(side, side))?;
        clip_geom.SetCornerRadius(Vector2::new(side / 2.0, side / 2.0))?;
        host.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geom)?)?;

        let (sym, fill_ratio) = match tool {
            AgentTool::ClaudeCode => (symbol::AI_CLAUDE_W, 0.88),
            AgentTool::Codex => (symbol::AI_CODEX_W, 0.88),
            AgentTool::Antigravity => (symbol::AI_ANTIGRAVITY_W, 0.88),
            AgentTool::OpenCode => (symbol::AI_OPENCODE_W, 0.88),
            AgentTool::WorkBuddy => (symbol::AI_WORKBUDDY_W, 1.0),
            AgentTool::Custom(_) => (symbol::AI_ANTIGRAVITY_W, 0.88),
        };
        let glyph_size = (side * fill_ratio).round().max(12.0) as u32;
        let brush = gfx.symbol_brush(sym, glyph_size)?;
        let sp = c.CreateSpriteVisual()?;
        sp.SetSize(Vector2::new(brush.width, brush.height))?;
        sp.SetOffset(Vector3::new(
            ((side - brush.width) / 2.0).round(),
            ((side - brush.height) / 2.0).round(),
            0.0,
        ))?;
        sp.SetBrush(&brush.brush)?;
        sp.SetOpacity(0.98)?;
        host.Children()?.InsertAtTop(&sp)?;
        layers.InsertAtTop(&host)?;
        self._labels.push(brush);
        Ok(())
    }

    #[allow(dead_code)]
    #[expect(clippy::too_many_arguments)]
    fn draw_badge(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        x: f32,
        y: f32,
        side: f32,
        bg: Color,
        monogram: &str,
    ) -> Result<()> {
        add_rounded_shape(&self.compositor, layers, x, y, side, side, side * 0.34, bg, None)?;
        let font_pt = if side >= self.px(34.0) { 15.0 } else { 11.0 };
        let lbl = gfx.ui_text_brush(monogram, self.scale, font_pt, Weight::Bold, Ink::Light, None)?;
        self.place_label(
            layers,
            &lbl,
            x + (side - lbl.width) / 2.0,
            y + (side - lbl.height) / 2.0,
            1.0,
        )?;
        self._labels.push(lbl);
        Ok(())
    }

    fn draw_album_art(
        &mut self,
        gfx: &Gfx,
        layers: &VisualCollection,
        track: &Track,
        x: f32,
        y: f32,
        side: f32,
        radius: f32,
    ) -> Result<()> {
        let c = self.compositor.clone();
        if track.art != 0
            && let Some(image) = self
                .media_watch
                .as_ref()
                .and_then(|w| w.artwork(track.art))
        {
            let brush = gfx.icon_brush(&image, side.max(16.0) as u32)?;
            let host = c.CreateContainerVisual()?;
            host.SetSize(Vector2::new(side, side))?;
            host.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
            let clip_geom = c.CreateRoundedRectangleGeometry()?;
            clip_geom.SetSize(Vector2::new(side, side))?;
            clip_geom.SetCornerRadius(Vector2::new(radius, radius))?;
            host.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geom)?)?;
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetSize(Vector2::new(side, side))?;
            sprite.SetBrush(&brush)?;
            host.Children()?.InsertAtTop(&sprite)?;
            layers.InsertAtTop(&host)?;
            return Ok(());
        }
        add_rounded_shape(&c, layers, x, y, side, side, radius, rgba(14, 96, 112, 255), None)?;
        let note_side = (side * 0.56).max(12.0);
        let note = gfx.symbol_brush(symbol::NOTE_W, note_side.round() as u32)?;
        self.place_label(layers, &note, x + (side - note.width) / 2.0, y + (side - note.height) / 2.0, 0.94)?;
        self._labels.push(note);
        Ok(())
    }

    fn place_label(
        &self,
        layers: &VisualCollection,
        label: &LabelBrush,
        x: f32,
        y: f32,
        opacity: f32,
    ) -> Result<()> {
        let v = self.compositor.CreateSpriteVisual()?;
        v.SetSize(Vector2::new(label.width, label.height))?;
        v.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        v.SetBrush(&label.brush)?;
        if opacity < 1.0 {
            v.SetOpacity(opacity)?;
        }
        layers.InsertAtTop(&v)?;
        Ok(())
    }

    fn on_click(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        let Some(action) = self
            .hits
            .iter()
            .find(|h| h.contains(x, y))
            .map(|h| h.action)
        else {
            if self.expanded.is_some() {
                self.expanded = None;
                return self.on_state_changed(gfx, true);
            }
            return Ok(());
        };

        match action {
            HitAction::Expand(slot) => {
                self.expanded = Some(slot);
                if slot == SlotKind::Agent
                    && let Some(u) = &mut self.usage
                {
                    u.refresh_if_older_than(Duration::from_secs(60));
                }
                self.on_state_changed(gfx, true)?;
            }
            HitAction::Collapse => {
                self.expanded = None;
                self.on_state_changed(gfx, true)?;
            }
            HitAction::MusicPrev | HitAction::MusicToggle | HitAction::MusicNext => {
                if let (Some(watch), Some(track)) = (&self.media_watch, &self.track) {
                    let ctrl = match action {
                        HitAction::MusicPrev => media::Control::Previous,
                        HitAction::MusicToggle => media::Control::PlayPause,
                        _ => media::Control::Next,
                    };
                    watch.send(track, ctrl);
                }
            }
            HitAction::CopySms => {
                if let Some(sms) = &mut self.sms {
                    let _ = copy_text_to_clipboard(&sms.code, true);
                    sms.copied = true;
                    sms.expires_at = Instant::now() + SMS_COPIED_TTL;
                    self.rim_accent = EMERALD;
                    if !self.lite() {
                        self.rim_glow = 1.0;
                    }
                    self.on_state_changed(gfx, false)?;
                }
            }
            HitAction::DismissSms => {
                self.sms = None;
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
            }
            HitAction::OpenBtFeatureSettings => {
                self.bt_prompt = None;
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
                open_settings_section("phone");
            }
            HitAction::DismissBtPrompt => {
                if let Some(p) = self.bt_prompt.take() {
                    dismiss_bt_prompt_forever(&p.device_id);
                }
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
            }
            HitAction::FocusAgent => {
                if let Some(agent) = self.agent.clone() {
                    focus_agent_window(&agent.tool, agent.window_hint.as_deref());
                    if agent.state == AgentRunState::Done {
                        self.agent = None;
                    }
                    self.expanded = None;
                    self.on_state_changed(gfx, false)?;
                }
            }
            HitAction::SendArtifactToPhone => {
                if let Some(path) = self
                    .agent
                    .as_ref()
                    .and_then(|a| a.artifact_path.clone())
                {
                    let port = PHONE_SYNC_PORT.load(Ordering::Acquire);
                    std::thread::spawn(move || {
                        let _ = send_file_via_drop(port, &path);
                    });
                    self.expanded = None;
                    self.on_state_changed(gfx, false)?;
                }
            }
            HitAction::DismissAgent => {
                self.agent = None;
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
            }
            HitAction::RefreshUsage => {
                if let Some(usage) = &mut self.usage {
                    usage.refresh(true);
                }
            }
            HitAction::CallAnswer => {
                emit_sound(IslandSoundCue::CallStop);
                let port = PHONE_SYNC_PORT.load(Ordering::Acquire);
                std::thread::spawn(move || {
                    let _ = send_bt_control(&BtControlCommand::AnswerCall);
                    let _ = send_call_action_to_drop(port, "answer");
                });
                self.call = None;
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
            }
            HitAction::CallReject => {
                emit_sound(IslandSoundCue::CallStop);
                let port = PHONE_SYNC_PORT.load(Ordering::Acquire);
                std::thread::spawn(move || {
                    let _ = send_bt_control(&BtControlCommand::RejectCall);
                    let _ = send_call_action_to_drop(port, "reject");
                });
                self.call = None;
                self.expanded = None;
                self.on_state_changed(gfx, false)?;
            }
            HitAction::CallMute => {
                emit_sound(IslandSoundCue::CallStop);
                if let Some(call) = &mut self.call {
                    call.muted = true;
                }
                self.on_state_changed(gfx, false)?;
            }
            HitAction::CancelLock => {
                trigger_cancel_lock();
                self.lock_countdown = None;
                if self.expanded == Some(SlotKind::LockCountdown) {
                    self.expanded = None;
                }
                self.on_state_changed(gfx, false)?;
            }
            HitAction::ApproveAgent | HitAction::RejectAgent => {
                let approved = action == HitAction::ApproveAgent;
                if let Some(req) = self.approval.take() {
                    let reply = ApprovalReply {
                        id: req.id,
                        approved,
                        reason: if approved {
                            "user_approved".to_owned()
                        } else {
                            "user_rejected".to_owned()
                        },
                    };
                    std::thread::spawn(move || {
                        let _ = send_approval_reply(&reply);
                    });
                    self.rim_accent = if approved { EMERALD } else { CRIMSON };
                    if !self.lite() {
                        self.rim_glow = 1.0;
                    }
                }
                if self.expanded == Some(SlotKind::Approval) {
                    self.expanded = None;
                }
                self.on_state_changed(gfx, false)?;
            }
        }
        Ok(())
    }

    fn has_hit(&self, screen_pt: POINT) -> bool {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &raw mut rect) }.is_err() {
            return false;
        }
        let lx = (screen_pt.x - rect.left) as f32;
        let ly = (screen_pt.y - rect.top) as f32;
        self.hits.iter().any(|h| h.contains(lx, ly))
    }

    fn check_outside_click(&mut self, gfx: &Gfx) -> Result<()> {
        if self.expanded.is_none() {
            self.stop_outside_timer();
            return Ok(());
        }
        let pressed = unsafe {
            GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0
                || GetAsyncKeyState(i32::from(VK_RBUTTON.0)) < 0
                || GetAsyncKeyState(i32::from(VK_MBUTTON.0)) < 0
        };
        if !pressed {
            return Ok(());
        }
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if unsafe { GetCursorPos(&raw mut pt) }.is_err()
            || unsafe { GetWindowRect(self.hwnd, &raw mut rect) }.is_err()
        {
            return Ok(());
        }
        let inside = pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom;
        if !inside {
            self.expanded = None;
            self.on_state_changed(gfx, true)?;
        }
        Ok(())
    }
}

impl Drop for DynamicIsland {
    fn drop(&mut self) {
        self._pipe = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            let _ = KillTimer(Some(self.hwnd), EXPIRY_TIMER);
            let _ = KillTimer(Some(self.hwnd), OUTSIDE_TIMER);
            let _ = KillTimer(Some(self.hwnd), USAGE_TIMER);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn island_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        MEDIA_CHANGED => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.on_media_changed(gfx);
                    }
                });
            });
        }
        IPC_EVENT => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.drain_ipc_events(gfx);
                    }
                });
            });
        }
        USAGE_CHANGED | CONFIG_SYNC => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                        && island.expanded == Some(SlotKind::Agent)
                    {
                        let _ = island.on_state_changed(gfx, false);
                    }
                });
            });
        }
        FOREGROUND_CHANGED => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.on_foreground_changed(gfx);
                    }
                });
            });
        }
        DISMISS_EXPANDED => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                        && island.expanded.is_some()
                    {
                        island.expanded = None;
                        let _ = island.on_state_changed(gfx, true);
                    }
                });
            });
        }
        BT_PROMPT_SHOW => {
            let pending = PENDING_BT_PROMPT.lock().ok().and_then(|mut g| g.take());
            if let Some((device_id, device_name)) = pending {
                crate::app::with_gfx(|gfx| {
                    ISLAND.with(|cell| {
                        if let Ok(mut g) = cell.try_borrow_mut()
                            && let Some(island) = g.as_mut()
                        {
                            island.bt_prompt = Some(BtPromptActivity {
                                device_id,
                                device_name,
                                expires_at: Instant::now() + Duration::from_secs(12),
                            });
                            island.expanded = Some(SlotKind::BtPrompt);
                            island.rim_accent = SKY;
                            if !island.lite() {
                                island.rim_glow = 0.85;
                            }
                            let _ = island.on_state_changed(gfx, true);
                        }
                    });
                });
            }
        }
        WM_TIMER if w.0 == ANIM_TIMER => {
            ISLAND.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(island) = g.as_mut()
                {
                    let _ = island.step_frame();
                }
            });
        }
        WM_TIMER if w.0 == EXPIRY_TIMER => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.on_expiry_tick(gfx);
                    }
                });
            });
        }
        WM_TIMER if w.0 == OUTSIDE_TIMER => {
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.check_outside_click(gfx);
                    }
                });
            });
        }
        WM_TIMER if w.0 == USAGE_TIMER => {
            ISLAND.with(|cell| {
                if let Ok(mut g) = cell.try_borrow_mut()
                    && let Some(island) = g.as_mut()
                    && usage::active_providers().any()
                    && let Some(u) = &mut island.usage
                {
                    u.refresh(false);
                }
            });
        }
        WM_LBUTTONUP => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            crate::app::with_gfx(|gfx| {
                ISLAND.with(|cell| {
                    if let Ok(mut g) = cell.try_borrow_mut()
                        && let Some(island) = g.as_mut()
                    {
                        let _ = island.on_click(gfx, x, y);
                    }
                });
            });
        }
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&raw mut pt) }.is_ok() {
                let clickable = ISLAND.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|g| g.as_ref().map(|i| i.has_hit(pt)))
                        .unwrap_or(false)
                });
                if clickable && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) } {
                    unsafe { SetCursor(Some(hand)) };
                    return LRESULT(1);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

fn send_file_via_drop(port: u16, path: &str) -> Result<()> {
    let url = format!("http://127.0.0.1:{port}/api/local/share");
    let body = serde_json::json!({ "path": path }).to_string();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    let _ = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()?;
    // `winova-drop` emits `IslandEvent::QrShare`, popping the native QR card
    // directly on screen without opening a web browser!
    Ok(())
}

fn send_call_action_to_drop(port: u16, action: &str) -> Result<()> {
    let url = format!("http://127.0.0.1:{port}/api/local/call-action");
    let body = serde_json::json!({ "action": action }).to_string();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    let _ = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()?;
    Ok(())
}

fn focus_agent_window(tool: &AgentTool, hint: Option<&str>) {
    struct Search<'a> {
        tool: &'a AgentTool,
        hint: Option<&'a str>,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut Search<'_>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut title_buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut title_buf) } as usize;
        let title = String::from_utf16_lossy(&title_buf[..len]);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let exe = process_exe_name(pid).unwrap_or_default();
        if search.tool.matches_foreground(&title, &exe, search.hint) {
            search.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut search = Search {
        tool,
        hint,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&raw mut search as isize));
    }
    if let Some(hwnd) = search.found {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub(crate) fn process_exe_name(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &raw mut len)
    }
    .is_ok();
    unsafe {
        let _ = CloseHandle(handle);
    }
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/']).next().map(str::to_owned)
}

#[expect(clippy::too_many_arguments)]
fn add_rounded_shape(
    c: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<()> {
    let geom = c.CreateRoundedRectangleGeometry()?;
    let inset = if stroke.is_some() { 0.5 } else { 0.0 };
    geom.SetOffset(Vector2::new(inset, inset))?;
    geom.SetSize(Vector2::new((w - inset * 2.0).max(1.0), (h - inset * 2.0).max(1.0)))?;
    geom.SetCornerRadius(Vector2::new(radius.min(w / 2.0), radius.min(h / 2.0)))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geom)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(s) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(s)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.SetSize(Vector2::new(w, h))?;
    visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    visual.Shapes()?.Append(&shape)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

fn make_bar_visual(c: &Compositor, w: f32, h: f32, color: Color) -> Result<ShapeVisual> {
    let geom = c.CreateRoundedRectangleGeometry()?;
    geom.SetSize(Vector2::new(w, h))?;
    geom.SetCornerRadius(Vector2::new(w / 2.0, w / 2.0))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geom)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(color)?)?;
    let v = c.CreateShapeVisual()?;
    v.SetSize(Vector2::new(w, h))?;
    v.Shapes()?.Append(&shape)?;
    Ok(v)
}

fn blend_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| ((x as f32) * (1.0 - t) + (y as f32) * t).round() as u8;
    Color {
        A: lerp(a.A, b.A),
        R: lerp(a.R, b.R),
        G: lerp(a.G, b.G),
        B: lerp(a.B, b.B),
    }
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underdamped_spring_overshoots_and_settles() {
        let mut s = Spring2::new(192.0);
        s.target = 86.0; // Running -> compact `[AI Icon | ✓]`
        let mut min_seen = 192.0f32;
        for _ in 0..120 {
            s.step(0.016, 20.5, 0.72, false);
            min_seen = min_seen.min(s.value);
        }
        assert!(min_seen < 86.0, "expected elastic overshoot below 86, got {min_seen}");
        assert!((s.value - 86.0).abs() < 0.25, "expected settle near 86, got {}", s.value);
    }

    #[test]
    fn lite_spring_has_no_overshoot_and_instant_snaps() {
        let mut lite = Spring2::new(192.0);
        lite.target = 86.0;
        let mut min_seen = 192.0f32;
        for _ in 0..120 {
            lite.step(0.016, 20.5, 1.0, false);
            min_seen = min_seen.min(lite.value);
        }
        assert!(min_seen >= 85.8, "critically damped spring should not overshoot: {min_seen}");

        let mut snap = Spring2::new(192.0);
        snap.target = 86.0;
        snap.step(0.016, 20.5, 0.72, true);
        assert_eq!(snap.value, 86.0);
        assert!(snap.settled());
    }
}
