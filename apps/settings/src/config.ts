import { invoke } from "@tauri-apps/api/core";

export type Language = "auto" | "es" | "en" | "zh";
/** The two surfaces the dock and the menu bar can wear. */
export type Surface = "dark" | "light";
export type DockRadius = "small" | "medium" | "large";
/** The per-frame budget; independent of "reduce motion", which is the clock. */
export type Effects = "auto" | "full" | "lite";
export type ClockOverrideMode = "timezone" | "custom";
export type AiProviderPreset = "deepseek" | "openai" | "ollama" | "custom";
export type RingtonePreset = "aurora" | "marimba" | "crystal" | "custom";
export type UpdateSource = "auto" | "mirror" | "github";

export interface BleLockConfig {
  enabled: boolean;
  deviceAddress: number;
  deviceName: string;
  rssiThreshold: number;
  awaySeconds: number;
}

export interface BtSyncConfig {
  enabled: boolean;
  deviceAddress: number;
  deviceName: string;
  hfpCalls: boolean;
  mapSms: boolean;
  pbapContacts: boolean;
  ancsNotifications: boolean;
  smsAutoCopy: boolean;
}

export interface PairedBtDevice {
  address: number;
  addressHex: string;
  name: string;
  connected: boolean;
  hasHfp: boolean;
  hasMap: boolean;
  hasPbap: boolean;
  hasBle: boolean;
  hasAncs: boolean;
}

export interface SoundConfig {
  enabled: boolean;
  volume: number;
  callRingtone: string;
  customRingtonePath: string;
  smsSound: boolean;
  aiDoneSound: boolean;
  dropSound: boolean;
}

export interface QrInfo {
  url: string;
  lanIp: string;
  smsWebhookUrl: string;
  callWebhookUrl: string;
  port: number;
  qrSvg: string;
}

export interface BleDevice {
  address: number;
  addressHex: string;
  name: string;
  rssi: number;
}

export interface HookStatus {
  tool: string;
  detected: boolean;
  installed: boolean;
  configPath: string;
}

export interface PhoneSyncConfig {
  enabled: boolean;
  port: number;
  token: string;
  smsAutoCopy: boolean;
  clipboardSync: boolean;
  downloadDir: string;
}

export interface AiAssistantConfig {
  enabled: boolean;
  provider: string;
  baseUrl: string;
  apiKey: string;
  model: string;
  fileOrganizeAi: boolean;
  clipboardAi: boolean;
  searchNlAi: boolean;
}

/** Mirrors `muelle_config::Config`. */
export interface Config {
  version: number;
  pinned: string[];
  recent: string[];
  autoHide: boolean;
  iconSize: number;
  magnification: boolean;
  magnifiedSize: number;
  genie: boolean;
  showMinimized: boolean;
  menuBar: boolean;
  menuBarAutoHide: boolean;
  dark: boolean;
  glassBlur: boolean;
  dockRadius: DockRadius;
  dockBottomGap: number;
  dockOutline: boolean;
  dynamicIsland: boolean;
  phoneSync: PhoneSyncConfig;
  btSync: BtSyncConfig;
  aiAssistant: AiAssistantConfig;
  bleLock: BleLockConfig;
  sound: SoundConfig;
  showIndicators: boolean;
  showRecents: boolean;
  bounceOnOpen: boolean;
  reduceMotion: boolean;
  effects: Effects;
  iconBackplate: boolean;
  iconPlateOverrides?: Record<string, "on" | "mask" | "off">;
  clockSyncSystem: boolean;
  clockMode: ClockOverrideMode;
  clockUtcOffsetMinutes: number;
  clockCustomOffsetMinutes: number;
  checkUpdates: boolean;
  autoUpdate: boolean;
  extensionsEnabled: boolean;
  updateSource: UpdateSource;
  language: Language;
}

export const ICON_SIZE = { min: 32, max: 96 } as const;
export const MAX_MAGNIFIED_SIZE = 160;
export const DOCK_BOTTOM_GAP = { min: 0, max: 48 } as const;

export const loadConfig = () => invoke<Config>("get_config");
export const defaultConfig = () => invoke<Config>("default_config");
export const getInitialSection = () => invoke<string | null>("get_initial_section");
export const saveConfig = (config: Config) => invoke<Config>("set_config", { config });
export const getAutostart = () => invoke<boolean>("get_autostart");
export const setAutostart = (enabled: boolean) => invoke<void>("set_autostart", { enabled });
export interface UpdateInfo {
  version: string;
  /** Release page with the notes, if the manifest has one. */
  notes: string | null;
}

/** Resolves to the newer version available, or null when up to date. */
export const checkUpdate = () => invoke<UpdateInfo | null>("check_update");
export const openReleaseNotes = (url: string) => invoke<void>("open_release_notes", { url });
export const openLocalDrop = (port: number) => invoke<void>("open_local_drop", { port });
export const getQrInfo = (port: number) => invoke<QrInfo>("get_qr_info", { port });
export const scanBleDevices = () => invoke<BleDevice[]>("scan_ble_devices");
export const listPairedBtDevices = () => invoke<PairedBtDevice[]>("list_paired_bt_devices");
export const previewRingtone = (preset: string, customPath: string, volume: number) =>
  invoke<void>("preview_ringtone", { preset, customPath, volume });
export const stopRingtone = () => invoke<void>("stop_ringtone");
export const pickAudioFile = () => invoke<string | null>("pick_audio_file");
export const getAgentHookStatuses = () => invoke<HookStatus[]>("get_agent_hook_statuses");
export const installAgentHook = (tool: string) => invoke<HookStatus[]>("install_agent_hook", { tool });
export const uninstallAgentHook = (tool: string) => invoke<HookStatus[]>("uninstall_agent_hook", { tool });
export const installUpdate = () => invoke<void>("install_update");
