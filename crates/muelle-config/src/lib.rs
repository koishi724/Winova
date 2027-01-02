//! Persistent Muelle configuration stored in `%APPDATA%\Muelle\config.json`.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_VERSION: u32 = 2;

/// Error reading or saving the configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("no se pudo acceder a `{path}`")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{path}` no es una configuración válida")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("no se pudo serializar la configuración")]
    Serialize(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockOverrideMode {
    #[default]
    Timezone,
    Custom,
}

pub const CLOCK_UTC_OFFSET_RANGE: (i32, i32) = (-720, 840);

/// User settings. Missing fields use their default values, so adding fields
/// does not break existing configuration files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    pub pinned: Vec<String>,
    pub recent: Vec<String>,
    /// The apps pinned to the Windows taskbar when the dock last looked, to
    /// bring pins and unpins made there (even while Muelle was closed) to the
    /// dock. `None` until it first looks.
    pub taskbar_pins: Option<Vec<String>>,
    #[serde(alias = "auto_hide")]
    pub auto_hide: bool,
    /// Icon side at rest, in logical pixels.
    pub icon_size: u32,
    pub magnification: bool,
    /// Side of the icon under the cursor, in logical pixels.
    pub magnified_size: u32,
    /// Genie effect when minimizing. On by default; while enabled, the dock
    /// turns off the system's own window transitions (see plan, "Efecto genio").
    pub genie: bool,
    /// Minimized windows get a live thumbnail in the right section of the
    /// dock. Off by default: they go into their app's icon instead.
    pub show_minimized: bool,
    /// macOS-style bar across the top with the clock and status items.
    pub menu_bar: bool,
    /// Keep the menu bar off screen until the pointer touches the top edge.
    pub menu_bar_auto_hide: bool,
    /// Dark surface. The dock, the menu bar and the panels they open are all
    /// either dark or light; there is nothing else to pick.
    pub dark: bool,
    /// Frosted glass: what is behind the surface is blurred. Off draws the same
    /// colour flat, with no blur at all.
    pub glass_blur: bool,
    /// Read-only migration: the `glass` key of files written before the surface
    /// became `dark` + `glass_blur`. `sanitized` folds it in and clears it.
    #[serde(default, rename = "glass", skip_serializing)]
    pub legacy_glass: Option<LegacyGlass>,
    /// Corner radius of the dock, in three steps.
    pub dock_radius: DockRadius,
    /// Distance between the dock and the bottom edge of the screen, in
    /// logical pixels.
    pub dock_bottom_gap: u32,
    /// Draw the thin rim around the dock.
    pub dock_outline: bool,
    /// Show the Dynamic Island in the menu bar (music, AI agent commander,
    /// SMS OTP, and transient system pills). Backward-compatible with legacy
    /// `aiUsage` JSON key.
    #[serde(alias = "aiUsage")]
    pub dynamic_island: bool,
    /// Built-in Phone Light-Sync (on-demand `winova-drop.exe`; 0 MB when off).
    #[serde(default)]
    pub phone_sync: PhoneSyncConfig,
    /// Native zero-app Bluetooth phone interop (`winova-bt.exe`; 0 MB when off).
    #[serde(default)]
    pub bt_sync: BtSyncConfig,
    /// Built-in AI Office Assistant (on-demand `winova-ai.exe`; 0 MB when off).
    #[serde(default)]
    pub ai_assistant: AiAssistantConfig,
    /// Bluetooth LE proximity auto-lock when the paired phone leaves the desk.
    #[serde(default)]
    pub ble_lock: BleLockConfig,
    /// Unified sound & ringtone settings (incoming call ringtone, OTP/AI/Drop chimes).
    #[serde(default)]
    pub sound: SoundConfig,
    /// The dot under apps that have windows open.
    pub show_indicators: bool,
    /// The section of recently used apps that are not pinned.
    pub show_recents: bool,
    /// Icons bounce while the app they open is starting.
    pub bounce_on_open: bool,
    /// Turn every transition into an instant cut: the genie, the magnification
    /// spring, the dock's slide, the Launchpad and the HUD open with no
    /// animation. For slow machines, and for when an animation misbehaves.
    ///
    /// This owns the timeline only — whether a transition interpolates at all.
    /// How much a frame may cost is `effects`, and neither one writes to the
    /// other: cutting the budget keeps the movement, and stopping the movement
    /// keeps the detail.
    pub reduce_motion: bool,
    /// How much work a frame may spend on blur, shadows and detail layers.
    /// `auto` asks the machine at start-up: a software rasteriser or a remote
    /// session gets the reduced tier, everything else the full one.
    pub effects: Effects,
    /// Wrap non-square / emblem app icons in an adaptive macOS-style rounded backplate.
    pub icon_backplate: bool,
    /// Per-app backplate overrides (lowercased app id -> force on/mask/off).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icon_plate_overrides: BTreeMap<String, IconPlateOverride>,
    /// Follow Windows' local timezone for all Winova clock/calendar displays.
    pub clock_sync_system: bool,
    /// How the independent display clock is configured when `clock_sync_system` is false.
    pub clock_mode: ClockOverrideMode,
    /// Fixed UTC offset in minutes when `clock_mode == ClockOverrideMode::Timezone`.
    pub clock_utc_offset_minutes: i32,
    /// Minute delta relative to real UTC when `clock_mode == ClockOverrideMode::Custom`.
    pub clock_custom_offset_minutes: i64,
    /// Settings asks GitHub Releases for a newer version when it opens. The
    /// only network access in Muelle, so it can be turned off.
    pub check_updates: bool,
    /// With `check_updates`: once a day, while the user is away from the
    /// computer, new versions are downloaded and installed without asking.
    pub auto_update: bool,
    /// Master switch for community extensions (`docs/extensions.md` §2).
    /// Off by default (Restricted Mode): installed extensions stay on disk
    /// without spawning processes until explicitly enabled.
    #[serde(default)]
    pub extensions_enabled: bool,
    /// Where Winova checks & downloads updates from (`koishi724/Winova`).
    /// `auto`: China-friendly mirror first with automatic GitHub direct fallback.
    #[serde(default)]
    pub update_source: UpdateSource,
    pub language: Language,
    /// Local document full-text content search (`winova-content.exe`; 0 MB when off).
    #[serde(default)]
    pub content_search: ContentSearchConfig,
    /// Official AI Agent MCP bridge settings (`winova-mcp.exe`).
    #[serde(default)]
    pub agent_bridge: AgentBridgeConfig,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct ContentSearchConfig {
    /// Master switch. Off by default: 0 processes, 0 MB RAM.
    pub enabled: bool,
    /// Extra directories to index beyond Desktop / Documents / Downloads.
    /// Empty means default 3 user folders only.
    pub extra_roots: Vec<String>,
}

impl Default for ContentSearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            extra_roots: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBridgeConfig {
    /// Require Dynamic Island approval before high-risk MCP UI/system actions.
    pub approval_required: bool,
    /// Protect user's current foreground focus when MCP inspects/captures windows.
    pub focus_shield: bool,
}

impl Default for AgentBridgeConfig {
    fn default() -> Self {
        Self {
            approval_required: true,
            focus_shield: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateSource {
    /// Automatically prefers China GitHub acceleration mirror when locale/timezone is China, falling back to GitHub direct.
    #[default]
    Auto,
    /// Always prefer China mirror proxies first, then fallback to GitHub direct.
    Mirror,
    /// Always connect directly to GitHub Releases (`github.com/koishi724/Winova`).
    Github,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct PhoneSyncConfig {
    /// Master switch for built-in Phone Light-Sync (`winova-drop.exe`).
    /// Off by default: 0 processes, 0 MB RAM.
    pub enabled: bool,
    /// Local HTTP + LocalSend v2 port (default `53317`).
    pub port: u16,
    /// Shared secret token for SMS / clipboard / web upload endpoints.
    /// Empty means auto-generate on first enable.
    pub token: String,
    /// Automatically copy incoming SMS OTP codes to clipboard (marked sensitive
    /// so they never pollute clipboard history).
    pub sms_auto_copy: bool,
    /// Allow instant LAN clipboard push/pull with paired phone.
    pub clipboard_sync: bool,
    /// Custom download directory for files sent from phone (empty = Downloads\WinovaDrop).
    pub download_dir: String,
}

impl Default for PhoneSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 53317,
            token: String::new(),
            sms_auto_copy: true,
            clipboard_sync: true,
            download_dir: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct AiAssistantConfig {
    /// Master switch for built-in AI Office Assistant (`winova-ai.exe`).
    /// Off by default: 0 processes, 0 MB RAM.
    pub enabled: bool,
    /// Provider preset: `"deepseek"`, `"openai"`, `"ollama"`, or `"custom"`.
    pub provider: String,
    /// OpenAI-compatible API base URL (e.g. `https://api.deepseek.com/v1` or `http://127.0.0.1:11434/v1`).
    pub base_url: String,
    /// User-supplied API key (optional for local Ollama).
    pub api_key: String,
    /// Model identifier (e.g. `deepseek-chat`, `gpt-4o-mini`, `qwen2.5:7b`).
    pub model: String,
    /// Enable optional AI content naming for unreadable files in Fileman Organize.
    pub file_organize_ai: bool,
    /// Enable zero-switch clipboard AI micro-actions (translate/summarize/polish/table).
    pub clipboard_ai: bool,
    /// Enable natural-language query expansion in Smart Search (`Win+S`).
    pub search_nl_ai: bool,
}

impl Default for AiAssistantConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "deepseek".to_owned(),
            base_url: "https://api.deepseek.com/v1".to_owned(),
            api_key: String::new(),
            model: "deepseek-chat".to_owned(),
            file_organize_ai: true,
            clipboard_ai: true,
            search_nl_ai: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct BtSyncConfig {
    /// Master switch for native zero-app Bluetooth phone interop (`winova-bt.exe`).
    /// Off by default: 0 processes, 0 MB RAM.
    pub enabled: bool,
    /// Paired phone 48-bit Bluetooth MAC address encoded in `u64` (0 = unset).
    pub device_address: u64,
    /// Friendly display name of the paired phone.
    pub device_name: String,
    /// Enable HFP (0x111F) incoming call notifications and Answer/Reject control.
    pub hfp_calls: bool,
    /// Enable MAP (0x1132 / 0x1133) real-time SMS push & OTP extraction.
    pub map_sms: bool,
    /// Enable PBAP (0x112F) on-demand contact name lookup for caller/sender display.
    pub pbap_contacts: bool,
    /// Enable BLE ANCS (7905F431) for iPhone notifications, calls & OTP extraction.
    pub ancs_notifications: bool,
    /// Automatically copy incoming SMS OTP codes to clipboard (marked sensitive).
    pub sms_auto_copy: bool,
}

impl Default for BtSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            device_address: 0,
            device_name: String::new(),
            hfp_calls: true,
            map_sms: true,
            pbap_contacts: true,
            ancs_notifications: true,
            sms_auto_copy: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct BleLockConfig {
    /// Enable BLE proximity auto-lock (0 watcher / 0 CPU when false).
    pub enabled: bool,
    /// Target BLE device 48-bit Bluetooth address encoded in `u64` (0 = unset).
    pub device_address: u64,
    /// Friendly display name of the paired phone/watch.
    pub device_name: String,
    /// Smoothed RSSI threshold in dBm below which the user is considered away.
    pub rssi_threshold: i16,
    /// Seconds the device must remain below threshold / absent before locking
    /// (last 5 seconds show a cancellable countdown in Dynamic Island).
    pub away_seconds: u32,
}

impl Default for BleLockConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            device_address: 0,
            device_name: String::new(),
            rssi_threshold: -78,
            away_seconds: 15,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct SoundConfig {
    /// Master switch for Winova sound effects and incoming call ringtones.
    pub enabled: bool,
    /// Playback volume percentage (`0..=100`).
    pub volume: u8,
    /// Incoming call ringtone preset: `"aurora"`, `"marimba"`, `"crystal"`, or `"custom"`.
    pub call_ringtone: String,
    /// User-selected local `.wav` / `.mp3` path when `call_ringtone == "custom"`.
    pub custom_ringtone_path: String,
    /// Play subtle chime on SMS OTP arrival.
    pub sms_sound: bool,
    /// Play subtle chime when an AI agent task completes (`[AI | ✓]`).
    pub ai_done_sound: bool,
    /// Play subtle pop when LAN file transfer finishes.
    pub drop_sound: bool,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: 80,
            call_ringtone: "aurora".to_owned(),
            custom_ringtone_path: String::new(),
            sms_sound: true,
            ai_done_sound: true,
            drop_sound: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IconPlateOverride {
    On,
    Mask,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Follow the Windows display language.
    #[default]
    Auto,
    Es,
    En,
    Zh,
}

/// The backdrop choice files carried before 2026-11-24, when the surface was a
/// single four-way switch. It only exists so an old `config.json` keeps its
/// look once; `sanitized` turns it into `dark` plus `glass_blur` and drops it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LegacyGlass {
    #[default]
    System,
    Dark,
    Light,
    Solid,
}

/// The per-frame budget. Distinct from `reduce_motion`, which stops the clock:
/// a reduced budget keeps everything moving, it just draws fewer, cheaper
/// layers — no blurred backdrop, fewer clouds, no precipitation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effects {
    /// Decide from the machine: hardware rasteriser, local session, no energy
    /// saver. The safe answer for a hand-edited file, too.
    #[default]
    Auto,
    /// Every effect the shell has.
    Full,
    /// The reduced budget, for low-end machines and long battery sessions.
    Lite,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockRadius {
    Small,
    #[default]
    Medium,
    Large,
}

impl DockRadius {
    /// Fraction of the dock's height used as its corner radius.
    #[must_use]
    pub fn factor(self) -> f32 {
        match self {
            Self::Small => 0.18,
            Self::Medium => 0.36,
            Self::Large => 0.5,
        }
    }
}

pub const ICON_SIZE_RANGE: (u32, u32) = (32, 96);
pub const MAX_MAGNIFIED_SIZE: u32 = 160;
pub const DOCK_BOTTOM_GAP_RANGE: (u32, u32) = (0, 48);

impl Config {
    /// Brings out-of-range values (a hand-edited file) back into range.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.icon_size = self.icon_size.clamp(ICON_SIZE_RANGE.0, ICON_SIZE_RANGE.1);
        self.magnified_size = self
            .magnified_size
            .clamp(self.icon_size, MAX_MAGNIFIED_SIZE);
        self.dock_bottom_gap = self
            .dock_bottom_gap
            .clamp(DOCK_BOTTOM_GAP_RANGE.0, DOCK_BOTTOM_GAP_RANGE.1);
        self.clock_utc_offset_minutes = self
            .clock_utc_offset_minutes
            .clamp(CLOCK_UTC_OFFSET_RANGE.0, CLOCK_UTC_OFFSET_RANGE.1);
        self.clock_custom_offset_minutes = self
            .clock_custom_offset_minutes
            .clamp(-52_560_000, 52_560_000);
        if self.phone_sync.port < 1024 {
            self.phone_sync.port = 53317;
        }
        if self.ai_assistant.base_url.trim().is_empty() {
            self.ai_assistant.base_url = "https://api.deepseek.com/v1".to_owned();
        }
        if self.ai_assistant.model.trim().is_empty() {
            self.ai_assistant.model = "deepseek-chat".to_owned();
        }
        self.ble_lock.rssi_threshold = self.ble_lock.rssi_threshold.clamp(-95, -45);
        self.ble_lock.away_seconds = self.ble_lock.away_seconds.clamp(5, 120);
        self.sound.volume = self.sound.volume.min(100);
        if self.sound.call_ringtone.trim().is_empty() {
            self.sound.call_ringtone = "aurora".to_owned();
        }
        if let Some(legacy) = self.legacy_glass.take() {
            match legacy {
                LegacyGlass::Dark => {
                    self.dark = true;
                    self.glass_blur = true;
                }
                LegacyGlass::Light => {
                    self.dark = false;
                    self.glass_blur = true;
                }
                LegacyGlass::Solid => self.glass_blur = false,
                LegacyGlass::System => {}
            }
        }
        if self.version < 2 {
            // Winova 不接受上游 Muelle 的自动更新：那会把我们的 fork 换掉。
            self.check_updates = false;
            self.auto_update = false;
            self.version = 2;
        }
        self
    }

    /// Scale of the icon under the cursor (1.0 = no magnification).
    #[must_use]
    pub fn max_scale(&self) -> f32 {
        if self.magnification {
            self.magnified_size as f32 / self.icon_size as f32
        } else {
            1.0
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            pinned: Vec::new(),
            recent: Vec::new(),
            taskbar_pins: None,
            auto_hide: false,
            icon_size: 48,
            magnification: true,
            magnified_size: 77,
            genie: true,
            show_minimized: false,
            menu_bar: true,
            menu_bar_auto_hide: false,
            dark: true,
            glass_blur: true,
            legacy_glass: None,
            dock_radius: DockRadius::Medium,
            dock_bottom_gap: 8,
            dock_outline: true,
            dynamic_island: true,
            phone_sync: PhoneSyncConfig::default(),
            bt_sync: BtSyncConfig::default(),
            ai_assistant: AiAssistantConfig::default(),
            ble_lock: BleLockConfig::default(),
            sound: SoundConfig::default(),
            show_indicators: true,
            show_recents: true,
            bounce_on_open: true,
            reduce_motion: false,
            effects: Effects::Auto,
            icon_backplate: true,
            icon_plate_overrides: BTreeMap::new(),
            clock_sync_system: true,
            clock_mode: ClockOverrideMode::Timezone,
            clock_utc_offset_minutes: 480,
            clock_custom_offset_minutes: 0,
            check_updates: false,
            auto_update: false,
            extensions_enabled: false,
            update_source: UpdateSource::Auto,
            language: Language::Auto,
            content_search: ContentSearchConfig::default(),
            agent_bridge: AgentBridgeConfig::default(),
        }
    }
}

/// Moves the settings folder from before the app was renamed to Winova.
pub fn migrate_legacy_folder() {
    let roaming = PathBuf::from(env::var_os("APPDATA").unwrap_or_default());
    let new = roaming.join("Winova");
    if new.exists() {
        return;
    }
    for old_name in ["Muelle", "WinDock"] {
        let old = roaming.join(old_name);
        if old.is_dir() {
            let _ = fs::rename(&old, &new);
            break;
        }
    }
}

#[must_use]
pub fn default_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("Winova")
        .join("config.json")
}

/// Reads the configuration. Returns `Ok(None)` if the file does not exist yet.
pub fn load(path: &Path) -> Result<Option<Config>, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    serde_json::from_str(&text)
        .map(|config: Config| Some(config.sanitized()))
        .map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
}

/// Saves the configuration atomically by writing a temporary file and renaming
/// it, so an interrupted write cannot leave a truncated file.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io_error)?;
    }
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, serde_json::to_string_pretty(config)?).map_err(io_error)?;
    fs::rename(&temporary, path).map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = env::temp_dir().join(format!("muelle-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder.join("config.json")
    }

    #[test]
    fn load_should_return_none_when_file_is_missing() {
        assert_eq!(load(&scratch("missing")).ok(), Some(None));
    }

    #[test]
    fn save_then_load_should_round_trip() {
        let path = scratch("round-trip");
        let config = Config {
            pinned: vec!["explorer".into()],
            ..Config::default()
        };
        save(&path, &config).ok();
        assert_eq!(load(&path).ok(), Some(Some(config)));
    }

    #[test]
    fn load_should_fill_missing_fields_with_defaults() {
        let path = scratch("partial");
        save(&path, &Config::default()).ok();
        fs::write(&path, "{}").ok();
        assert_eq!(load(&path).ok(), Some(Some(Config::default())));
    }

    #[test]
    fn load_should_give_older_files_the_new_behavior_defaults() {
        let path = scratch("before-behavior");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"version":1,"iconSize":56}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert_eq!(config.icon_size, 56);
        assert!(config.show_indicators && config.show_recents && config.bounce_on_open);
        // Winova never enables upstream update checks, even for older files.
        assert!(!config.check_updates);
        assert!(!config.auto_update);
        assert!(config.dynamic_island);
        assert!(!config.phone_sync.enabled);
        assert!(!config.ai_assistant.enabled);
        assert!(!config.show_minimized);
        assert!(!config.content_search.enabled);
        assert!(config.content_search.extra_roots.is_empty());
        assert!(config.agent_bridge.approval_required);
        assert!(config.agent_bridge.focus_shield);
    }

    #[test]
    fn content_search_and_agent_bridge_serde_defaults_and_camel_case() {
        let cfg: Config = serde_json::from_str(
            r#"{"contentSearch":{"enabled":true,"extraRoots":["D:\\Docs"]},"agentBridge":{"approvalRequired":false}}"#,
        )
        .expect("parse partial v4 config");
        assert!(cfg.content_search.enabled);
        assert_eq!(cfg.content_search.extra_roots, vec!["D:\\Docs".to_owned()]);
        assert!(!cfg.agent_bridge.approval_required);
        assert!(cfg.agent_bridge.focus_shield);

        let value = serde_json::to_value(Config::default()).expect("serialize");
        assert_eq!(value["contentSearch"]["enabled"], false);
        assert_eq!(value["agentBridge"]["approvalRequired"], true);
        assert_eq!(value["agentBridge"]["focusShield"], true);
    }

    #[test]
    fn load_should_accept_legacy_ai_usage_alias() {
        let path = scratch("legacy-ai-usage");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"aiUsage":false}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(!config.dynamic_island);
    }

    #[test]
    fn effects_should_default_to_auto() {
        assert_eq!(Config::default().effects, Effects::Auto);
    }

    #[test]
    fn load_should_read_the_effects_tier() {
        let path = scratch("effects");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"effects":"lite"}"#).ok();
        assert_eq!(load(&path).ok().flatten().unwrap_or_default().effects, Effects::Lite);

        fs::write(&path, r#"{"effects":"full"}"#).ok();
        assert_eq!(load(&path).ok().flatten().unwrap_or_default().effects, Effects::Full);

        // The reduction of motion is a different setting and must not follow it.
        fs::write(&path, r#"{"effects":"lite"}"#).ok();
        assert!(!load(&path).ok().flatten().unwrap_or_default().reduce_motion);
    }

    #[test]
    fn load_should_read_show_minimized() {
        let path = scratch("show-minimized");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"showMinimized":true}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(config.show_minimized);
    }

    #[test]
    fn load_should_read_turned_off_update_checks() {
        let path = scratch("no-update-checks");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"checkUpdates":false}"#).ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(!config.check_updates);
    }

    #[test]
    fn load_should_read_the_behavior_settings() {
        let path = scratch("behavior");
        save(&path, &Config::default()).ok();
        fs::write(
            &path,
            r#"{"activeAppClick":"nothing","showRecents":false,"bounceOnOpen":false}"#,
        )
        .ok();
        let config = load(&path).ok().flatten().unwrap_or_default();
        assert!(!config.show_recents && !config.bounce_on_open);
    }

    #[test]
    fn load_should_fail_on_invalid_json() {
        let path = scratch("invalid");
        save(&path, &Config::default()).ok();
        fs::write(&path, "esto no es json").ok();
        assert!(matches!(load(&path), Err(ConfigError::Parse { .. })));
    }

    #[test]
    fn sanitized_should_clamp_icon_size() {
        let config = Config {
            icon_size: 500,
            ..Config::default()
        };
        assert_eq!(config.sanitized().icon_size, ICON_SIZE_RANGE.1);
    }

    #[test]
    fn sanitized_should_clamp_the_dock_bottom_gap() {
        let config = Config {
            dock_bottom_gap: 500,
            ..Config::default()
        };
        assert_eq!(
            config.sanitized().dock_bottom_gap,
            DOCK_BOTTOM_GAP_RANGE.1
        );
    }

    #[test]
    fn sanitized_should_never_magnify_below_the_icon_size() {
        let config = Config {
            icon_size: 80,
            magnified_size: 40,
            ..Config::default()
        };
        assert_eq!(config.sanitized().magnified_size, 80);
    }

    #[test]
    fn max_scale_should_be_one_when_magnification_is_off() {
        let config = Config {
            magnification: false,
            ..Config::default()
        };
        assert_eq!(config.max_scale(), 1.0);
    }

    #[test]
    fn genie_should_be_on_by_default() {
        assert!(Config::default().genie);
    }

    #[test]
    fn load_should_fold_the_old_backdrop_into_dark_and_blur() {
        let path = scratch("legacy-glass");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"glass":"light","glassOpacity":20}"#).ok();
        let light = load(&path).ok().flatten().unwrap_or_default();
        assert!(!light.dark);
        assert!(light.glass_blur);
        assert_eq!(light.legacy_glass, None);

        fs::write(&path, r#"{"glass":"solid"}"#).ok();
        let solid = load(&path).ok().flatten().unwrap_or_default();
        assert!(!solid.glass_blur);
        assert!(solid.dark);

        fs::write(&path, r#"{"glass":"dark"}"#).ok();
        let dark = load(&path).ok().flatten().unwrap_or_default();
        assert!(dark.dark && dark.glass_blur);
    }

    #[test]
    fn save_should_not_write_the_legacy_key() {
        let path = scratch("legacy-key-dropped");
        save(&path, &Config::default()).ok();
        let text = fs::read_to_string(&path).unwrap_or_default();
        assert!(!text.contains("legacyGlass"));
        assert!(text.contains("\"glassBlur\": true"));
        assert!(text.contains("\"dark\": true"));
    }

    #[test]
    fn load_should_read_files_written_before_camel_case_keys() {
        let path = scratch("legacy-keys");
        save(&path, &Config::default()).ok();
        fs::write(&path, r#"{"version":1,"pinned":["a"],"auto_hide":true}"#).ok();
        let loaded = load(&path).ok().flatten();
        assert_eq!(loaded.map(|config| config.auto_hide), Some(true));
    }

    #[test]
    fn clock_override_defaults_and_round_trips() {
        let config = Config::default();
        assert!(config.clock_sync_system);
        assert_eq!(config.clock_mode, ClockOverrideMode::Timezone);
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("\"clockSyncSystem\""));
        assert!(json.contains("\"clockMode\":\"timezone\""));
        let parsed: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.clock_mode, ClockOverrideMode::Timezone);
        // Legacy JSON without the field falls back to system sync.
        let legacy: Config = serde_json::from_str("{}").unwrap();
        assert!(legacy.clock_sync_system);
    }

    #[test]
    fn clock_override_sanitized_clamps_offsets() {
        let clamped = Config {
            clock_utc_offset_minutes: 9999,
            clock_custom_offset_minutes: i64::MAX,
            ..Config::default()
        }
        .sanitized();
        assert_eq!(clamped.clock_utc_offset_minutes, 840);
        assert_eq!(clamped.clock_custom_offset_minutes, 52_560_000);
        let clamped_min = Config {
            clock_utc_offset_minutes: -9999,
            clock_custom_offset_minutes: i64::MIN,
            ..Config::default()
        }
        .sanitized();
        assert_eq!(clamped_min.clock_utc_offset_minutes, -720);
        assert_eq!(clamped_min.clock_custom_offset_minutes, -52_560_000);
    }

    #[test]
    fn icon_backplate_defaults_on_and_overrides_round_trip() {
        let path = scratch("icon-plate");
        let mut config = Config::default();
        assert!(config.icon_backplate);
        assert!(config.icon_plate_overrides.is_empty());
        config
            .icon_plate_overrides
            .insert("c:\\app\\obs64.exe".into(), IconPlateOverride::On);
        config
            .icon_plate_overrides
            .insert("c:\\app\\sticky.exe".into(), IconPlateOverride::Mask);
        config
            .icon_plate_overrides
            .insert("c:\\app\\note.exe".into(), IconPlateOverride::Off);
        save(&path, &config).ok();
        let loaded = load(&path).ok().flatten().unwrap_or_default();
        assert!(loaded.icon_backplate);
        assert_eq!(
            loaded.icon_plate_overrides.get("c:\\app\\obs64.exe"),
            Some(&IconPlateOverride::On)
        );
        assert_eq!(
            loaded.icon_plate_overrides.get("c:\\app\\sticky.exe"),
            Some(&IconPlateOverride::Mask)
        );
        assert_eq!(
            loaded.icon_plate_overrides.get("c:\\app\\note.exe"),
            Some(&IconPlateOverride::Off)
        );
    }
}
