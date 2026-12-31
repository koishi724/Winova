import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type AiAssistantConfig,
  type AiProviderPreset,
  type BleDevice,
  type ClockOverrideMode,
  type Config,
  type DockRadius,
  type Effects,
  type HookStatus,
  type Language,
  type PairedBtDevice,
  type PhoneSyncConfig,
  type QrInfo,
  type RingtonePreset,
  type Surface,
  type UpdateInfo,
  type UpdateSource,
  DOCK_BOTTOM_GAP,
  ICON_SIZE,
  MAX_MAGNIFIED_SIZE,
  checkUpdate,
  defaultConfig,
  getAgentHookStatuses,
  getAutostart,
  getInitialSection,
  getQrInfo,
  installAgentHook,
  installUpdate,
  listPairedBtDevices,
  loadConfig,
  openLocalDrop,
  openReleaseNotes,
  pickAudioFile,
  previewRingtone,
  saveConfig,
  scanBleDevices,
  setAutostart,
  stopRingtone,
  uninstallAgentHook,
} from "./config";
import { ChoiceGrid, Field, Group, Slider, SubField, Toggle } from "./controls";
import { CloseIcon, LogoMark, MaximizeIcon, MinimizeIcon } from "./icons";
import { UpdateBanner } from "./UpdateBanner";
import en from "./i18n/en.json";
import es from "./i18n/es.json";
import zh from "./i18n/zh.json";

type SectionId = "dock" | "windows" | "menubar" | "smart" | "sound" | "system";

const SECTIONS: readonly SectionId[] = ["dock", "windows", "menubar", "smart", "sound", "system"];

function hookToolLabel(tool: string): string {
  switch (tool) {
    case "claude_code":
      return "Claude Code";
    case "codex":
      return "Codex";
    case "opencode":
      return "OpenCode";
    default:
      return tool;
  }
}

const AI_PROVIDER_DEFAULTS: Record<Exclude<AiProviderPreset, "custom">, { baseUrl: string; model: string }> = {
  deepseek: { baseUrl: "https://api.deepseek.com/v1", model: "deepseek-chat" },
  openai: { baseUrl: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  ollama: { baseUrl: "http://127.0.0.1:11434/v1", model: "qwen2.5:7b" },
};

function generatePairingToken(): string {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const bytes = new Uint8Array(8);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => alphabet[b % alphabet.length]).join("");
}

/** Offsets in minutes from UTC, covering UTC-12:00 through UTC+14:00. */
const TIMEZONE_PRESETS: readonly { offset: number; label: string }[] = [
  { offset: -720, label: "UTC-12:00 国际日期变更线西 / Baker Island" },
  { offset: -660, label: "UTC-11:00 美属萨摩亚 / Pago Pago" },
  { offset: -600, label: "UTC-10:00 檀香山 / 夏威夷 Honolulu" },
  { offset: -570, label: "UTC-09:30 马克萨斯群岛 Marquesas" },
  { offset: -540, label: "UTC-09:00 安克雷奇 Anchorage" },
  { offset: -480, label: "UTC-08:00 洛杉矶 / 温哥华 Los Angeles" },
  { offset: -420, label: "UTC-07:00 丹佛 / 凤凰城 Denver" },
  { offset: -360, label: "UTC-06:00 芝加哥 / 墨西哥城 Chicago" },
  { offset: -300, label: "UTC-05:00 纽约 / 多伦多 New York" },
  { offset: -240, label: "UTC-04:00 哈瓦那 / 加拉加斯 Caracas" },
  { offset: -210, label: "UTC-03:30 纽芬兰 St. John's" },
  { offset: -180, label: "UTC-03:00 布宜诺斯艾利斯 Buenos Aires" },
  { offset: -120, label: "UTC-02:00 南乔治亚岛 South Georgia" },
  { offset: -60, label: "UTC-01:00 亚速尔群岛 Azores" },
  { offset: 0, label: "UTC+00:00 伦敦 / 里斯本 London" },
  { offset: 60, label: "UTC+01:00 巴黎 / 柏林 / 罗马 Paris" },
  { offset: 120, label: "UTC+02:00 开罗 / 雅典 / 开普敦 Cairo" },
  { offset: 180, label: "UTC+03:00 莫斯科 / 利雅得 Moscow" },
  { offset: 210, label: "UTC+03:30 德黑兰 Tehran" },
  { offset: 240, label: "UTC+04:00 迪拜 / 阿布扎比 Dubai" },
  { offset: 270, label: "UTC+04:30 喀布尔 Kabul" },
  { offset: 300, label: "UTC+05:00 伊斯兰堡 / 卡拉奇 Karachi" },
  { offset: 330, label: "UTC+05:30 孟买 / 新德里 Mumbai" },
  { offset: 345, label: "UTC+05:45 加德满都 Kathmandu" },
  { offset: 360, label: "UTC+06:00 达卡 / 阿拉木图 Dhaka" },
  { offset: 390, label: "UTC+06:30 仰光 Yangon" },
  { offset: 420, label: "UTC+07:00 曼谷 / 雅加达 / 河内 Bangkok" },
  { offset: 480, label: "UTC+08:00 北京 / 上海 / 台北 Beijing" },
  { offset: 540, label: "UTC+09:00 东京 / 首尔 Tokyo" },
  { offset: 570, label: "UTC+09:30 阿德莱德 / 达尔文 Adelaide" },
  { offset: 600, label: "UTC+10:00 悉尼 / 关岛 Sydney" },
  { offset: 630, label: "UTC+10:30 豪勋爵岛 Lord Howe" },
  { offset: 660, label: "UTC+11:00 新喀里多尼亚 Nouméa" },
  { offset: 720, label: "UTC+12:00 奥克兰 / 斐济 Auckland" },
  { offset: 765, label: "UTC+12:45 查塔姆群岛 Chatham" },
  { offset: 780, label: "UTC+13:00 努库阿洛法 / 汤加 Nuku'alofa" },
  { offset: 840, label: "UTC+14:00 基里蒂马蒂 / 圣诞岛 Kiritimati" },
];

const pad2 = (n: number) => String(n).padStart(2, "0");

function formatOffsetLabel(min: number): string {
  const sign = min < 0 ? "-" : "+";
  const abs = Math.abs(min);
  return `UTC${sign}${pad2(Math.floor(abs / 60))}:${pad2(abs % 60)}`;
}

function formatShownTime(deltaMin: number, withSeconds = true): string {
  const d = new Date(Date.now() + deltaMin * 60000);
  const base = `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())} ${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())}`;
  return withSeconds ? `${base}:${pad2(d.getUTCSeconds())}` : base;
}

/** `val` is "YYYY-MM-DDTHH:mm" (wall clock the user wants displayed).
 * Parsed as UTC components so JS local timezone NEVER contaminates it,
 * matching Rust's `GetSystemTime() + delta_minutes`. */
function wallStringToUtcDeltaMinutes(val: string): number {
  const [d, tm] = val.split("T");
  if (!d || !tm) return 0;
  const [y, m, day] = d.split("-").map(Number);
  const [hh, mm] = tm.split(":").map(Number);
  if (![y, m, day, hh, mm].every(Number.isFinite)) return 0;
  const targetAsUtcMs = Date.UTC(y, m - 1, day, hh, mm, 0);
  return Math.round((targetAsUtcMs - Date.now()) / 60000);
}

function utcDeltaMinutesToWallString(deltaMin: number): string {
  const shown = new Date(Date.now() + deltaMin * 60000);
  return `${shown.getUTCFullYear()}-${pad2(shown.getUTCMonth() + 1)}-${pad2(shown.getUTCDate())}T${pad2(shown.getUTCHours())}:${pad2(shown.getUTCMinutes())}`;
}

type UpdateState =
  | { kind: "off" }
  | { kind: "checking" }
  | { kind: "current" }
  | { kind: "available"; info: UpdateInfo }
  | { kind: "installing"; info: UpdateInfo; progress: number | null }
  | { kind: "installFailed"; info: UpdateInfo }
  | { kind: "error" };

const toUpdateState = (found: UpdateInfo | null): UpdateState =>
  found ? { kind: "available", info: found } : { kind: "current" };

/** An update is waiting for the user: the banner and the dot show. */
const pendingUpdate = (state: UpdateState): UpdateInfo | null =>
  state.kind === "available" || state.kind === "installing" || state.kind === "installFailed"
    ? state.info
    : null;

interface ProgressEvent {
  downloaded: number;
  total: number | null;
}
type Texts = typeof es;

/** Dragging a slider saves at most this often; the dock redraws on each save. */
const SAVE_DELAY_MS = 60;
/** How long the reset button stays armed after the first click. */
const RESET_CONFIRM_MS = 4000;

function textsFor(language: Language): Texts {
  const locale = navigator.language.toLowerCase();
  if (language === "zh" || (language === "auto" && locale.startsWith("zh"))) {
    return zh;
  }
  const spanish = language === "es" || (language === "auto" && locale.startsWith("es"));
  return spanish ? es : en;
}

export function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [section, setSection] = useState<SectionId>("dock");
  const [failed, setFailed] = useState(false);
  const [version, setVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateState>({ kind: "checking" });
  const [confirmingReset, setConfirmingReset] = useState(false);
  /** "Later" hides the banner until Settings is opened again. */
  const [bannerDismissed, setBannerDismissed] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [customDraft, setCustomDraft] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [showApiKey, setShowApiKey] = useState(false);
  const [qrInfo, setQrInfo] = useState<QrInfo | null>(null);
  const [qrError, setQrError] = useState(false);
  const [bleDevices, setBleDevices] = useState<BleDevice[] | null>(null);
  const [bleScanning, setBleScanning] = useState(false);
  const [pairedBtDevices, setPairedBtDevices] = useState<PairedBtDevice[] | null>(null);
  const [btLoading, setBtLoading] = useState(false);
  const [hookStatuses, setHookStatuses] = useState<HookStatus[]>([]);
  const [hookBusy, setHookBusy] = useState<string | null>(null);
  const [hookError, setHookError] = useState<string | null>(null);
  const pending = useRef<Config | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const resetTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let alive = true;
    Promise.all([loadConfig(), getAutostart()])
      .then(([loaded, starts]) => {
        if (!alive) return;
        setConfig(loaded);
        setAutostartState(starts);
        // The only network access in Winova, and the user can turn it off.
        if (!loaded.checkUpdates) {
          setUpdateState({ kind: "off" });
          return;
        }
        checkUpdate()
          .then((found) => alive && setUpdateState(toUpdateState(found)))
          .catch(() => alive && setUpdateState({ kind: "error" }));
      })
      .catch(() => alive && setFailed(true));
    getVersion()
      .then((current) => alive && setVersion(current))
      .catch(() => {});
    getInitialSection()
      .then((initial) => {
        if (alive && initial && (SECTIONS as readonly string[]).includes(initial)) {
          setSection(initial as SectionId);
        }
      })
      .catch(() => {});
    const progress = listen<ProgressEvent>("update-progress", ({ payload }) => {
      const share = payload.total ? Math.min(payload.downloaded / payload.total, 1) : null;
      setUpdateState((state) => (state.kind === "installing" ? { ...state, progress: share } : state));
    });
    const navigate = listen<string>("navigate-section", ({ payload }) => {
      if (SECTIONS.includes(payload as SectionId)) {
        setSection(payload as SectionId);
      }
    });
    return () => {
      alive = false;
      window.clearTimeout(timer.current);
      window.clearTimeout(resetTimer.current);
      progress.then((unlisten) => unlisten()).catch(() => {});
      navigate.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);

  // Live preview ticks once a second only while the clock panel is expanded.
  const clockPanelOpen = section === "menubar" && config !== null && !config.clockSyncSystem;
  useEffect(() => {
    if (!clockPanelOpen) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [clockPanelOpen]);

  const refreshQr = useCallback((port: number) => {
    setQrError(false);
    getQrInfo(port)
      .then((info) => {
        setQrInfo(info);
        setQrError(false);
      })
      .catch(() => {
        setQrInfo(null);
        setQrError(true);
      });
  }, []);

  // Load inline QR and native AI hook statuses whenever Smart tab is open.
  const phoneSyncOn = config?.phoneSync.enabled ?? false;
  const phoneSyncPort = config?.phoneSync.port ?? 53317;
  const phoneSyncToken = config?.phoneSync.token ?? "";
  useEffect(() => {
    if (section !== "smart") return;
    getAgentHookStatuses()
      .then((list) => setHookStatuses(list))
      .catch(() => {});
  }, [section]);

  useEffect(() => {
    if (section !== "smart" || !phoneSyncOn) {
      setQrInfo(null);
      return;
    }
    const timerId = window.setTimeout(() => refreshQr(phoneSyncPort), 350);
    return () => window.clearTimeout(timerId);
  }, [section, phoneSyncOn, phoneSyncPort, phoneSyncToken, refreshQr]);

  // Stop any preview audio if user leaves the Sound tab or closes Settings.
  useEffect(() => {
    if (section !== "sound") {
      stopRingtone().catch(() => {});
    }
  }, [section]);

  const runBleScan = useCallback(() => {
    if (bleScanning) return;
    setBleScanning(true);
    scanBleDevices()
      .then((list) => setBleDevices(list))
      .catch(() => setBleDevices([]))
      .finally(() => setBleScanning(false));
  }, [bleScanning]);

  const refreshPairedBt = useCallback(() => {
    if (btLoading) return;
    setBtLoading(true);
    listPairedBtDevices()
      .then((list) => setPairedBtDevices(list))
      .catch(() => setPairedBtDevices([]))
      .finally(() => setBtLoading(false));
  }, [btLoading]);

  const btSyncOn = config?.btSync.enabled ?? false;
  useEffect(() => {
    if (section === "smart" && btSyncOn && pairedBtDevices === null && !btLoading) {
      refreshPairedBt();
    }
  }, [section, btSyncOn, pairedBtDevices, btLoading, refreshPairedBt]);

  const toggleAgentHook = useCallback((tool: string, installed: boolean) => {
    setHookBusy(tool);
    setHookError(null);
    const req = installed ? uninstallAgentHook(tool) : installAgentHook(tool);
    req
      .then((list) => setHookStatuses(list))
      .catch((err) => setHookError(String(err)))
      .finally(() => setHookBusy(null));
  }, []);

  // Shows the change at once and saves the latest value shortly after, so a
  // slider drag does not write the file on every pixel.
  const update = useCallback((patch: Partial<Config>) => {
    setConfig((current) => {
      if (!current) return current;
      const next = { ...current, ...patch };
      if (next.magnifiedSize < next.iconSize) next.magnifiedSize = next.iconSize;
      pending.current = next;
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        const latest = pending.current;
        pending.current = null;
        if (latest) {
          saveConfig(latest)
            .then(() => setFailed(false))
            .catch(() => setFailed(true));
        }
      }, SAVE_DELAY_MS);
      return next;
    });
  }, []);

  const changeAutostart = useCallback((enabled: boolean) => {
    setAutostartState(enabled);
    setAutostart(enabled).catch(() => {
      setAutostartState(!enabled);
      setFailed(true);
    });
  }, []);

  const recheck = useCallback(() => {
    setUpdateState({ kind: "checking" });
    checkUpdate()
      .then((found) => setUpdateState(toUpdateState(found)))
      .catch(() => setUpdateState({ kind: "error" }));
  }, []);

  const install = useCallback((info: UpdateInfo) => {
    setUpdateState({ kind: "installing", info, progress: null });
    // On success the installer replaces this app and this process exits.
    installUpdate().catch(() => setUpdateState({ kind: "installFailed", info }));
  }, []);

  const showNotes = useCallback((info: UpdateInfo) => {
    if (info.notes) openReleaseNotes(info.notes).catch(() => {});
  }, []);

  // Two clicks: the first arms the button, the second resets. Pinned and
  // recent apps stay; they belong to the user, not to the settings.
  const reset = useCallback(() => {
    if (!confirmingReset) {
      setConfirmingReset(true);
      resetTimer.current = window.setTimeout(() => setConfirmingReset(false), RESET_CONFIRM_MS);
      return;
    }
    setConfirmingReset(false);
    defaultConfig()
      .then(({ pinned: _pinned, recent: _recent, ...defaults }) => update(defaults))
      .catch(() => setFailed(true));
  }, [confirmingReset, update]);

  const copySnippet = useCallback((key: string, value: string) => {
    navigator.clipboard.writeText(value).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1600);
    }).catch(() => {});
  }, []);

  if (!config) return <div className="window" />;
  const t = textsFor(config.language);
  const appWindow = getCurrentWindow();
  const waiting = pendingUpdate(updateState);
  // An update the user asked for keeps its banner even after "Later".
  const showBanner =
    waiting !== null && (!bannerDismissed || updateState.kind !== "available");
  const columns = section === "dock" || section === "menubar" ? 3 : 2;

  return (
    <div className="window">
      <header className="titlebar" data-tauri-drag-region>
        <div className="brand">
          <LogoMark />
          <span className="brand-name">Winova</span>
          <span className="brand-slash">/</span>
          <span className="brand-page">{t.settings}</span>
        </div>
        <nav className="tabs" aria-label={t.settings}>
          {SECTIONS.map((id) => (
            <button
              key={id}
              type="button"
              className="tab"
              aria-current={section === id ? "page" : undefined}
              onClick={() => setSection(id)}
            >
              {sectionTitle(t, id)}
              {id === "system" && waiting ? (
                <span className="tab-dot" role="img" aria-label={t.updateBadge} />
              ) : null}
            </button>
          ))}
        </nav>
        <div className="caption-buttons">
          <button
            type="button"
            className="caption-button"
            aria-label={t.minimize}
            onClick={() => appWindow.minimize()}
          >
            <MinimizeIcon />
          </button>
          <button
            type="button"
            className="caption-button"
            aria-label={t.zoom}
            onClick={() => appWindow.toggleMaximize()}
          >
            <MaximizeIcon />
          </button>
          <button
            type="button"
            className="caption-button close"
            aria-label={t.close}
            onClick={() => appWindow.close()}
          >
            <CloseIcon />
          </button>
        </div>
      </header>

      <main className="content">
        <h1 className="sr-only">{sectionTitle(t, section)}</h1>
        {showBanner && waiting ? (
          <UpdateBanner
            t={t}
            info={waiting}
            progress={updateState.kind === "installing" ? updateState.progress : null}
            installing={updateState.kind === "installing"}
            failed={updateState.kind === "installFailed"}
            onInstall={() => install(waiting)}
            onLater={() => setBannerDismissed(true)}
            onNotes={() => showNotes(waiting)}
          />
        ) : null}

        <div className={`board board-${columns}`} key={section}>
          {section === "dock" ? (
            <>
              <Group title={t.groupSize}>
                <Field label={t.size}>
                  <Slider
                    label={t.size}
                    value={config.iconSize}
                    min={ICON_SIZE.min}
                    max={ICON_SIZE.max}
                    before={t.small}
                    after={t.large}
                    valueText={`${config.iconSize} px`}
                    onChange={(iconSize) => update({ iconSize })}
                  />
                </Field>
                <Field label={t.magnification} hint={t.magnificationHint} inline>
                  <Toggle
                    label={t.magnification}
                    checked={config.magnification}
                    onChange={(magnification) => update({ magnification })}
                  />
                </Field>
                <SubField open={config.magnification} label={t.magnifiedSize}>
                  <Slider
                    label={t.magnifiedSize}
                    value={config.magnifiedSize}
                    min={config.iconSize}
                    max={MAX_MAGNIFIED_SIZE}
                    before={t.small}
                    after={t.large}
                    valueText={`${config.magnifiedSize} px`}
                    onChange={(magnifiedSize) => update({ magnifiedSize })}
                  />
                </SubField>
                <Field label={t.cornerRadius}>
                  <ChoiceGrid<DockRadius>
                    label={t.cornerRadius}
                    columns={3}
                    value={config.dockRadius}
                    options={[
                      { value: "small", label: t.radiusSmall, mode: "radius-small" },
                      { value: "medium", label: t.radiusMedium, mode: "radius-medium" },
                      { value: "large", label: t.radiusLarge, mode: "radius-large" },
                    ]}
                    onChange={(dockRadius) => update({ dockRadius })}
                  />
                </Field>
                <Field label={t.bottomGap}>
                  <Slider
                    label={t.bottomGap}
                    value={config.dockBottomGap}
                    min={DOCK_BOTTOM_GAP.min}
                    max={DOCK_BOTTOM_GAP.max}
                    before={t.gapSmall}
                    after={t.gapLarge}
                    valueText={`${config.dockBottomGap} px`}
                    onChange={(dockBottomGap) => update({ dockBottomGap })}
                  />
                </Field>
              </Group>

              <Group title={t.groupAppearance}>
                <Field label={t.surface}>
                  <ChoiceGrid<Surface>
                    label={t.surface}
                    value={config.dark ? "dark" : "light"}
                    options={[
                      { value: "dark", label: t.surfaceDark, mode: "dark" },
                      { value: "light", label: t.surfaceLight, mode: "light" },
                    ]}
                    onChange={(surface) => update({ dark: surface === "dark" })}
                  />
                </Field>
                <Field label={t.glassBlur} hint={t.glassBlurHint} inline>
                  <Toggle
                    label={t.glassBlur}
                    checked={config.glassBlur}
                    onChange={(glassBlur) => update({ glassBlur })}
                  />
                </Field>
                <Field label={t.iconBackplate} hint={t.iconBackplateHint} inline>
                  <Toggle
                    label={t.iconBackplate}
                    checked={config.iconBackplate}
                    onChange={(iconBackplate) => update({ iconBackplate })}
                  />
                </Field>
              </Group>

              <Group title={t.groupBehavior}>
                <Field label={t.autoHide} hint={t.autoHideHint} inline>
                  <Toggle
                    label={t.autoHide}
                    checked={config.autoHide}
                    onChange={(autoHide) => update({ autoHide })}
                  />
                </Field>
                <Field label={t.bounceOnOpen} inline>
                  <Toggle
                    label={t.bounceOnOpen}
                    checked={config.bounceOnOpen}
                    onChange={(bounceOnOpen) => update({ bounceOnOpen })}
                  />
                </Field>
                <Field label={t.showIndicators} inline>
                  <Toggle
                    label={t.showIndicators}
                    checked={config.showIndicators}
                    onChange={(showIndicators) => update({ showIndicators })}
                  />
                </Field>
                <Field label={t.showRecents} hint={t.showRecentsHint} inline>
                  <Toggle
                    label={t.showRecents}
                    checked={config.showRecents}
                    onChange={(showRecents) => update({ showRecents })}
                  />
                </Field>
              </Group>
            </>
          ) : section === "windows" ? (
            <>
              <Group title={t.motionGroup}>
                <Field label={t.reduceMotion} hint={t.reduceMotionHint} inline>
                  <Toggle
                    label={t.reduceMotion}
                    checked={config.reduceMotion}
                    onChange={(reduceMotion) => update({ reduceMotion })}
                  />
                </Field>
              </Group>
              <Group title={t.minimizeAnimation}>
                <Field label={t.genie} hint={t.genieHint} inline>
                  <Toggle
                    label={t.genie}
                    checked={config.genie}
                    onChange={(genie) => update({ genie })}
                  />
                </Field>
              </Group>
              <Group title={t.windowInDock}>
                <Field label={t.showMinimized} hint={t.showMinimizedHint} inline>
                  <Toggle
                    label={t.showMinimized}
                    checked={config.showMinimized}
                    onChange={(showMinimized) => update({ showMinimized })}
                  />
                </Field>
              </Group>
            </>
          ) : section === "menubar" ? (
            <>
              <Group title={t.menuBar}>
                <Field label={t.menuBarShow} hint={t.menuBarHint} inline>
                  <Toggle
                    label={t.menuBarShow}
                    checked={config.menuBar}
                    onChange={(menuBar) => update({ menuBar })}
                  />
                </Field>
                <SubField open={config.menuBar} label={t.menuBarAutoHide} hint={t.menuBarAutoHideHint} inline>
                  <Toggle
                    label={t.menuBarAutoHide}
                    checked={config.menuBarAutoHide}
                    onChange={(menuBarAutoHide) => update({ menuBarAutoHide })}
                  />
                </SubField>
              </Group>
              <Group title={t.statusArea}>
                <Field label={t.dynamicIsland} hint={t.dynamicIslandHint} inline>
                  <Toggle
                    label={t.dynamicIsland}
                    checked={config.dynamicIsland}
                    onChange={(dynamicIsland) => update({ dynamicIsland })}
                  />
                </Field>
              </Group>
              <Group title={t.clockGroup}>
                <Field label={t.clockSyncSystem} hint={t.clockSyncSystemHint} inline>
                  <Toggle
                    label={t.clockSyncSystem}
                    checked={config.clockSyncSystem}
                    onChange={(clockSyncSystem) => update({ clockSyncSystem })}
                  />
                </Field>
                <div
                  className="sub-field clock-sub-panel"
                  data-open={!config.clockSyncSystem}
                  inert={config.clockSyncSystem}
                >
                  <div className="sub-field-clip">
                    <div className="clock-panel-inner">
                      <div className="clock-preview">
                        <div className="clock-preview-main">
                          <span className="field-hint">
                            {t.clockShownNow} ·{" "}
                            {config.clockMode === "timezone"
                              ? formatOffsetLabel(config.clockUtcOffsetMinutes)
                              : t.clockModeCustom}
                          </span>
                        </div>
                        <div className="clock-preview-main">
                          <span className="clock-preview-shown">
                            {formatShownTime(
                              config.clockMode === "timezone"
                                ? config.clockUtcOffsetMinutes
                                : config.clockCustomOffsetMinutes,
                            )}
                          </span>
                          <span className="clock-preview-sys">
                            {t.clockSystemNow}{" "}
                            {(() => {
                              void nowMs;
                              const local = new Date();
                              return `${pad2(local.getHours())}:${pad2(local.getMinutes())}:${pad2(local.getSeconds())}`;
                            })()}
                          </span>
                        </div>
                        <span className="clock-preview-hint">{t.clockPreviewNote}</span>
                      </div>
                      <div>
                        <span className="clock-field-label">{t.clockMode}</span>
                        <ChoiceGrid<ClockOverrideMode>
                          label={t.clockMode}
                          value={config.clockMode}
                          options={[
                            { value: "timezone", label: t.clockModeTimezone },
                            { value: "custom", label: t.clockModeCustom },
                          ]}
                          onChange={(clockMode) => {
                            if (clockMode === "custom") {
                              const initDelta =
                                config.clockCustomOffsetMinutes === 0
                                  ? -new Date().getTimezoneOffset()
                                  : config.clockCustomOffsetMinutes;
                              setCustomDraft(utcDeltaMinutesToWallString(initDelta));
                              update({ clockMode, clockCustomOffsetMinutes: initDelta });
                              return;
                            }
                            update({ clockMode });
                          }}
                        />
                      </div>
                      {config.clockMode === "timezone" ? (
                        <div>
                          <label className="clock-field-label" htmlFor="clock-tz-select">
                            {t.clockTimezone}
                          </label>
                          <select
                            id="clock-tz-select"
                            className="select"
                            value={config.clockUtcOffsetMinutes}
                            onChange={(e) =>
                              update({ clockUtcOffsetMinutes: Number(e.target.value) })
                            }
                          >
                            {!TIMEZONE_PRESETS.some(
                              (preset) => preset.offset === config.clockUtcOffsetMinutes,
                            ) ? (
                              <option value={config.clockUtcOffsetMinutes}>
                                {formatOffsetLabel(config.clockUtcOffsetMinutes)}
                              </option>
                            ) : null}
                            {TIMEZONE_PRESETS.map((preset) => (
                              <option key={preset.offset} value={preset.offset}>
                                {preset.label}
                              </option>
                            ))}
                          </select>
                        </div>
                      ) : (
                        <div>
                          <label className="clock-field-label" htmlFor="clock-custom-input">
                            {t.clockCustomTime}
                          </label>
                          <div className="clock-custom-row">
                            <input
                              id="clock-custom-input"
                              type="datetime-local"
                              className="time-input"
                              value={
                                customDraft ??
                                utcDeltaMinutesToWallString(config.clockCustomOffsetMinutes)
                              }
                              onChange={(e) => setCustomDraft(e.target.value)}
                            />
                            <button
                              type="button"
                              className="push push-primary"
                              onClick={() => {
                                const val =
                                  customDraft ??
                                  utcDeltaMinutesToWallString(config.clockCustomOffsetMinutes);
                                const delta = wallStringToUtcDeltaMinutes(val);
                                update({ clockCustomOffsetMinutes: delta });
                              }}
                            >
                              {t.clockApply}
                            </button>
                          </div>
                          <div className="clock-quick-row">
                            <button
                              type="button"
                              className="push"
                              onClick={() => {
                                const delta = config.clockCustomOffsetMinutes - 60;
                                update({ clockCustomOffsetMinutes: delta });
                                setCustomDraft(utcDeltaMinutesToWallString(delta));
                              }}
                            >
                              {t.clockNudgeMinus1h}
                            </button>
                            <button
                              type="button"
                              className="push"
                              onClick={() => {
                                const delta = config.clockCustomOffsetMinutes + 60;
                                update({ clockCustomOffsetMinutes: delta });
                                setCustomDraft(utcDeltaMinutesToWallString(delta));
                              }}
                            >
                              {t.clockNudgePlus1h}
                            </button>
                            <button
                              type="button"
                              className="push"
                              onClick={() => {
                                // Rust renders `UTC + custom_delta`; to show the
                                // machine's wall time, delta = local UTC offset.
                                const delta = -new Date().getTimezoneOffset();
                                update({ clockCustomOffsetMinutes: delta });
                                setCustomDraft(utcDeltaMinutesToWallString(delta));
                              }}
                            >
                              {t.clockMatchSystem}
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              </Group>
            </>
          ) : section === "smart" ? (
            <>
              <Group title={t.btSyncGroup}>
                <div className="zero-footprint-row">
                  <span className="badge-zero">{t.zeroFootprintBadge}</span>
                </div>
                <Field label={t.btSyncEnable} hint={t.btSyncEnableHint} inline>
                  <Toggle
                    label={t.btSyncEnable}
                    checked={config.btSync.enabled}
                    onChange={(enabled) => update({ btSync: { ...config.btSync, enabled } })}
                  />
                </Field>
                <div
                  className="sub-field smart-sub-panel"
                  data-open={config.btSync.enabled}
                  inert={!config.btSync.enabled}
                >
                  <div className="sub-field-clip">
                    <div className="smart-panel-inner">
                      <div className="ble-device-bar">
                        <div>
                          <span className="clock-field-label">{t.btSyncDevice}</span>
                          <div className="ble-bound-name">
                            {config.btSync.deviceAddress !== 0
                              ? `${config.btSync.deviceName || "Phone"} (${config.btSync.deviceAddress.toString(16).toUpperCase().padStart(12, "0")})`
                              : t.btSyncUnbound}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="push"
                          disabled={btLoading}
                          onClick={refreshPairedBt}
                        >
                          {btLoading ? t.btSyncLoading : t.btSyncRefresh}
                        </button>
                      </div>

                      {pairedBtDevices !== null && (
                        <div className="ble-scan-list">
                          {pairedBtDevices.length === 0 ? (
                            <p className="qr-tip">{t.btSyncEmpty}</p>
                          ) : (
                            pairedBtDevices.map((dev) => {
                              const selected = dev.address === config.btSync.deviceAddress;
                              return (
                                <button
                                  key={dev.addressHex}
                                  type="button"
                                  className={`ble-item${selected ? " is-selected" : ""}`}
                                  onClick={() =>
                                    update({
                                      btSync: {
                                        ...config.btSync,
                                        deviceAddress: dev.address,
                                        deviceName: dev.name || dev.addressHex,
                                      },
                                    })
                                  }
                                >
                                  <div className="bt-dev-left">
                                    <span className="ble-item-name">{dev.name || dev.addressHex}</span>
                                    <span className="ble-item-meta">{dev.addressHex}</span>
                                  </div>
                                  <div className="bt-proto-tags">
                                    {dev.hasHfp && <span className="bt-tag is-hfp">HFP</span>}
                                    {dev.hasMap && <span className="bt-tag is-map">MAP</span>}
                                    {dev.hasPbap && <span className="bt-tag">PBAP</span>}
                                    {dev.hasAncs && <span className="bt-tag is-ancs">ANCS</span>}
                                    {!dev.hasHfp && !dev.hasMap && !dev.hasAncs && dev.hasBle && (
                                      <span className="bt-tag">BLE</span>
                                    )}
                                  </div>
                                </button>
                              );
                            })
                          )}
                        </div>
                      )}

                      <Field label={t.btSyncHfp} hint={t.btSyncHfpHint} inline>
                        <Toggle
                          label={t.btSyncHfp}
                          checked={config.btSync.hfpCalls}
                          onChange={(hfpCalls) => update({ btSync: { ...config.btSync, hfpCalls } })}
                        />
                      </Field>

                      <Field label={t.btSyncMap} hint={t.btSyncMapHint} inline>
                        <Toggle
                          label={t.btSyncMap}
                          checked={config.btSync.mapSms}
                          onChange={(mapSms) => update({ btSync: { ...config.btSync, mapSms } })}
                        />
                      </Field>

                      <Field label={t.btSyncPbap} hint={t.btSyncPbapHint} inline>
                        <Toggle
                          label={t.btSyncPbap}
                          checked={config.btSync.pbapContacts}
                          onChange={(pbapContacts) =>
                            update({ btSync: { ...config.btSync, pbapContacts } })
                          }
                        />
                      </Field>

                      <Field label={t.btSyncAncs} hint={t.btSyncAncsHint} inline>
                        <Toggle
                          label={t.btSyncAncs}
                          checked={config.btSync.ancsNotifications}
                          onChange={(ancsNotifications) =>
                            update({ btSync: { ...config.btSync, ancsNotifications } })
                          }
                        />
                      </Field>

                      <Field label={t.btSyncAutoCopy} hint={t.btSyncAutoCopyHint} inline>
                        <Toggle
                          label={t.btSyncAutoCopy}
                          checked={config.btSync.smsAutoCopy}
                          onChange={(smsAutoCopy) =>
                            update({ btSync: { ...config.btSync, smsAutoCopy } })
                          }
                        />
                      </Field>

                      <div className="snippet-card">
                        <span className="clock-field-label">{t.btSyncGuideTitle}</span>
                        <p className="qr-tip">{t.btSyncGuideAndroid}</p>
                        <p className="qr-tip">{t.btSyncGuideIos}</p>
                        <p className="qr-tip">{t.btSyncGuideNote}</p>
                      </div>
                    </div>
                  </div>
                </div>
              </Group>

              <Group title={t.phoneSyncGroup}>
                <div className="zero-footprint-row">
                  <span className="badge-zero">{t.zeroFootprintBadge}</span>
                </div>
                <Field label={t.phoneSyncEnable} hint={t.phoneSyncEnableHint} inline>
                  <Toggle
                    label={t.phoneSyncEnable}
                    checked={config.phoneSync.enabled}
                    onChange={(enabled) => {
                      const next: PhoneSyncConfig = {
                        ...config.phoneSync,
                        enabled,
                        token:
                          enabled && !config.phoneSync.token.trim()
                            ? generatePairingToken()
                            : config.phoneSync.token,
                      };
                      update({ phoneSync: next });
                    }}
                  />
                </Field>
                <div
                  className="sub-field smart-sub-panel"
                  data-open={config.phoneSync.enabled}
                  inert={!config.phoneSync.enabled}
                >
                  <div className="sub-field-clip">
                    <div className="smart-panel-inner">
                      <div className="smart-grid-2">
                        <div>
                          <label className="clock-field-label" htmlFor="phone-sync-port">
                            {t.phoneSyncPort}
                          </label>
                          <input
                            id="phone-sync-port"
                            type="number"
                            min={1024}
                            max={65535}
                            className="text-input"
                            value={config.phoneSync.port}
                            onChange={(e) =>
                              update({
                                phoneSync: {
                                  ...config.phoneSync,
                                  port: Math.max(1024, Math.min(65535, Number(e.target.value) || 53317)),
                                },
                              })
                            }
                          />
                        </div>
                        <div>
                          <label className="clock-field-label" htmlFor="phone-sync-token">
                            {t.phoneSyncToken}
                          </label>
                          <div className="inline-input-row">
                            <input
                              id="phone-sync-token"
                              type="text"
                              className="text-input mono"
                              value={config.phoneSync.token}
                              onChange={(e) =>
                                update({
                                  phoneSync: { ...config.phoneSync, token: e.target.value },
                                })
                              }
                            />
                            <button
                              type="button"
                              className="push"
                              onClick={() =>
                                update({
                                  phoneSync: {
                                    ...config.phoneSync,
                                    token: generatePairingToken(),
                                  },
                                })
                              }
                            >
                              {t.phoneSyncRegen}
                            </button>
                          </div>
                        </div>
                      </div>

                      <Field label={t.phoneSyncSmsAutoCopy} hint={t.phoneSyncSmsAutoCopyHint} inline>
                        <Toggle
                          label={t.phoneSyncSmsAutoCopy}
                          checked={config.phoneSync.smsAutoCopy}
                          onChange={(smsAutoCopy) =>
                            update({ phoneSync: { ...config.phoneSync, smsAutoCopy } })
                          }
                        />
                      </Field>

                      <Field label={t.phoneSyncClipboard} hint={t.phoneSyncClipboardHint} inline>
                        <Toggle
                          label={t.phoneSyncClipboard}
                          checked={config.phoneSync.clipboardSync}
                          onChange={(clipboardSync) =>
                            update({ phoneSync: { ...config.phoneSync, clipboardSync } })
                          }
                        />
                      </Field>

                      <div className="qr-inline-card">
                        <div className="snippet-head">
                          <span className="clock-field-label">{t.qrCardTitle}</span>
                          <div className="inline-actions">
                            <button
                              type="button"
                              className="push push-mini"
                              onClick={() => refreshQr(config.phoneSync.port)}
                            >
                              {t.qrRefresh}
                            </button>
                            <button
                              type="button"
                              className="push push-mini"
                              onClick={() => openLocalDrop(config.phoneSync.port).catch(() => {})}
                            >
                              {t.phoneSyncOpenWeb}
                            </button>
                          </div>
                        </div>
                        {qrInfo ? (
                          <div className="qr-inline-body">
                            <div className="qr-frame">
                              <img
                                className="qr-inline-img"
                                src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(qrInfo.qrSvg)}`}
                                alt={t.qrCardTitle}
                              />
                            </div>
                            <div className="qr-inline-meta">
                              <p className="qr-tip">{t.qrScanTip}</p>
                              <code className="snippet-code">{qrInfo.url}</code>
                              <button
                                type="button"
                                className="push push-mini"
                                onClick={() => copySnippet("qr-url", qrInfo.url)}
                              >
                                {copiedKey === "qr-url" ? t.phoneSyncCopied : t.phoneSyncCopy}
                              </button>
                            </div>
                          </div>
                        ) : (
                          <p className="qr-tip">{qrError ? t.qrUnavailable : t.qrUnavailable}</p>
                        )}
                      </div>

                      <div className="snippet-card">
                        <div className="snippet-head">
                          <span className="clock-field-label">{t.phoneSyncWebhookLabel}</span>
                          <button
                            type="button"
                            className="push push-mini"
                            onClick={() =>
                              copySnippet(
                                "sms-webhook",
                                qrInfo?.smsWebhookUrl ||
                                  `http://<PC-LAN-IP>:${config.phoneSync.port}/api/sms?token=${config.phoneSync.token}`,
                              )
                            }
                          >
                            {copiedKey === "sms-webhook" ? t.phoneSyncCopied : t.phoneSyncCopy}
                          </button>
                        </div>
                        <code className="snippet-code">
                          {`POST ${qrInfo?.smsWebhookUrl || `http://<PC-LAN-IP>:${config.phoneSync.port}/api/sms?token=${config.phoneSync.token || "TOKEN"}`}`}
                        </code>
                      </div>

                      <div className="snippet-card">
                        <div className="snippet-head">
                          <span className="clock-field-label">{t.callWebhookLabel}</span>
                          <button
                            type="button"
                            className="push push-mini"
                            onClick={() =>
                              copySnippet(
                                "call-webhook",
                                qrInfo?.callWebhookUrl ||
                                  `http://<PC-LAN-IP>:${config.phoneSync.port}/api/call?token=${config.phoneSync.token}`,
                              )
                            }
                          >
                            {copiedKey === "call-webhook" ? t.phoneSyncCopied : t.phoneSyncCopy}
                          </button>
                        </div>
                        <code className="snippet-code">
                          {`POST ${qrInfo?.callWebhookUrl || `http://<PC-LAN-IP>:${config.phoneSync.port}/api/call?token=${config.phoneSync.token || "TOKEN"}`}  {"caller":"张三","state":"ringing"}`}
                        </code>
                      </div>
                    </div>
                  </div>
                </div>
              </Group>

              <Group title={t.bleLockGroup}>
                <div className="zero-footprint-row">
                  <span className="badge-zero">{t.zeroFootprintBadge}</span>
                </div>
                <Field label={t.bleLockEnable} hint={t.bleLockEnableHint} inline>
                  <Toggle
                    label={t.bleLockEnable}
                    checked={config.bleLock.enabled}
                    onChange={(enabled) => update({ bleLock: { ...config.bleLock, enabled } })}
                  />
                </Field>
                <div
                  className="sub-field smart-sub-panel"
                  data-open={config.bleLock.enabled}
                  inert={!config.bleLock.enabled}
                >
                  <div className="sub-field-clip">
                    <div className="smart-panel-inner">
                      <div className="ble-device-bar">
                        <div>
                          <span className="clock-field-label">{t.bleLockDevice}</span>
                          <div className="ble-bound-name">
                            {config.bleLock.deviceAddress !== 0
                              ? `${config.bleLock.deviceName || "BLE"} (${config.bleLock.deviceAddress.toString(16).toUpperCase().padStart(12, "0")})`
                              : t.bleLockUnbound}
                          </div>
                        </div>
                        <button
                          type="button"
                          className="push"
                          disabled={bleScanning}
                          onClick={runBleScan}
                        >
                          {bleScanning ? t.bleLockScanning : t.bleLockScan}
                        </button>
                      </div>

                      {bleDevices !== null && (
                        <div className="ble-scan-list">
                          {bleDevices.length === 0 ? (
                            <p className="qr-tip">{t.bleLockEmpty}</p>
                          ) : (
                            bleDevices.slice(0, 8).map((dev) => {
                              const selected = dev.address === config.bleLock.deviceAddress;
                              return (
                                <button
                                  key={dev.addressHex}
                                  type="button"
                                  className={`ble-item${selected ? " is-selected" : ""}`}
                                  onClick={() =>
                                    update({
                                      bleLock: {
                                        ...config.bleLock,
                                        deviceAddress: dev.address,
                                        deviceName: dev.name || dev.addressHex,
                                      },
                                    })
                                  }
                                >
                                  <span className="ble-item-name">
                                    {dev.name || dev.addressHex}
                                  </span>
                                  <span className="ble-item-meta">
                                    {dev.addressHex} · {dev.rssi} dBm
                                  </span>
                                </button>
                              );
                            })
                          )}
                        </div>
                      )}

                      <Field label={t.bleLockRssi}>
                        <Slider
                          label={t.bleLockRssi}
                          value={config.bleLock.rssiThreshold}
                          min={-95}
                          max={-50}
                          before="-95 dBm"
                          after="-50 dBm"
                          valueText={`${config.bleLock.rssiThreshold} dBm`}
                          onChange={(rssiThreshold) =>
                            update({ bleLock: { ...config.bleLock, rssiThreshold } })
                          }
                        />
                      </Field>

                      <Field label={t.bleLockAway} hint={t.bleLockAwayHint}>
                        <Slider
                          label={t.bleLockAway}
                          value={config.bleLock.awaySeconds}
                          min={5}
                          max={60}
                          before="5 s"
                          after="60 s"
                          valueText={`${config.bleLock.awaySeconds} s`}
                          onChange={(awaySeconds) =>
                            update({ bleLock: { ...config.bleLock, awaySeconds } })
                          }
                        />
                      </Field>
                    </div>
                  </div>
                </div>
              </Group>

              <Group title={t.aiAssistantGroup}>
                <div className="zero-footprint-row">
                  <span className="badge-zero">{t.zeroFootprintBadge}</span>
                </div>
                <Field label={t.aiAssistantEnable} hint={t.aiAssistantEnableHint} inline>
                  <Toggle
                    label={t.aiAssistantEnable}
                    checked={config.aiAssistant.enabled}
                    onChange={(enabled) =>
                      update({ aiAssistant: { ...config.aiAssistant, enabled } })
                    }
                  />
                </Field>
                <div
                  className="sub-field smart-sub-panel"
                  data-open={config.aiAssistant.enabled}
                  inert={!config.aiAssistant.enabled}
                >
                  <div className="sub-field-clip">
                    <div className="smart-panel-inner">
                      <div>
                        <span className="clock-field-label">{t.aiProvider}</span>
                        <ChoiceGrid<AiProviderPreset>
                          label={t.aiProvider}
                          value={(["deepseek", "openai", "ollama", "custom"].includes(config.aiAssistant.provider)
                            ? config.aiAssistant.provider
                            : "custom") as AiProviderPreset}
                          options={[
                            { value: "deepseek", label: "DeepSeek" },
                            { value: "openai", label: "OpenAI" },
                            { value: "ollama", label: t.aiProviderOllama },
                            { value: "custom", label: t.aiProviderCustom },
                          ]}
                          onChange={(provider) => {
                            const next: AiAssistantConfig = {
                              ...config.aiAssistant,
                              provider,
                              ...(provider !== "custom" ? AI_PROVIDER_DEFAULTS[provider] : {}),
                            };
                            update({ aiAssistant: next });
                          }}
                        />
                      </div>

                      <div>
                        <label className="clock-field-label" htmlFor="ai-base-url">
                          {t.aiBaseUrl}
                        </label>
                        <input
                          id="ai-base-url"
                          type="url"
                          className="text-input mono"
                          value={config.aiAssistant.baseUrl}
                          onChange={(e) =>
                            update({
                              aiAssistant: { ...config.aiAssistant, baseUrl: e.target.value },
                            })
                          }
                        />
                      </div>

                      <div className="smart-grid-2">
                        <div>
                          <label className="clock-field-label" htmlFor="ai-api-key">
                            {t.aiApiKey}
                          </label>
                          <div className="inline-input-row">
                            <input
                              id="ai-api-key"
                              type={showApiKey ? "text" : "password"}
                              className="text-input mono"
                              placeholder="sk-..."
                              value={config.aiAssistant.apiKey}
                              onChange={(e) =>
                                update({
                                  aiAssistant: { ...config.aiAssistant, apiKey: e.target.value },
                                })
                              }
                            />
                            <button
                              type="button"
                              className="push"
                              onClick={() => setShowApiKey((v) => !v)}
                            >
                              {showApiKey ? "••" : "👁"}
                            </button>
                          </div>
                        </div>
                        <div>
                          <label className="clock-field-label" htmlFor="ai-model">
                            {t.aiModel}
                          </label>
                          <input
                            id="ai-model"
                            type="text"
                            className="text-input mono"
                            value={config.aiAssistant.model}
                            onChange={(e) =>
                              update({
                                aiAssistant: { ...config.aiAssistant, model: e.target.value },
                              })
                            }
                          />
                        </div>
                      </div>

                      <Field label={t.aiFeatureOrganize} hint={t.aiFeatureOrganizeHint} inline>
                        <Toggle
                          label={t.aiFeatureOrganize}
                          checked={config.aiAssistant.fileOrganizeAi}
                          onChange={(fileOrganizeAi) =>
                            update({ aiAssistant: { ...config.aiAssistant, fileOrganizeAi } })
                          }
                        />
                      </Field>

                      <Field label={t.aiFeatureClipboard} hint={t.aiFeatureClipboardHint} inline>
                        <Toggle
                          label={t.aiFeatureClipboard}
                          checked={config.aiAssistant.clipboardAi}
                          onChange={(clipboardAi) =>
                            update({ aiAssistant: { ...config.aiAssistant, clipboardAi } })
                          }
                        />
                      </Field>

                      <Field label={t.aiFeatureSearch} hint={t.aiFeatureSearchHint} inline>
                        <Toggle
                          label={t.aiFeatureSearch}
                          checked={config.aiAssistant.searchNlAi}
                          onChange={(searchNlAi) =>
                            update({ aiAssistant: { ...config.aiAssistant, searchNlAi } })
                          }
                        />
                      </Field>

                      <div className="snippet-card">
                        <div className="snippet-head">
                          <span className="clock-field-label">{t.aiHooksGroup}</span>
                        </div>
                        <p className="qr-tip">{t.aiHooksIntro}</p>
                        <div className="hook-list">
                          {hookStatuses.map((h) => (
                            <div key={h.tool} className="hook-row">
                              <div className="hook-info">
                                <span className="hook-name">{hookToolLabel(h.tool)}</span>
                                <span className={`hook-badge${h.installed ? " is-on" : ""}`}>
                                  {h.installed
                                    ? t.aiHookInstalled
                                    : h.detected
                                      ? t.aiHookDetected
                                      : t.aiHookNotDetected}
                                </span>
                              </div>
                              <button
                                type="button"
                                className={`push push-mini${h.installed ? "" : " push-primary"}`}
                                disabled={hookBusy === h.tool}
                                onClick={() => toggleAgentHook(h.tool, h.installed)}
                              >
                                {hookBusy === h.tool
                                  ? t.aiHookWorking
                                  : h.installed
                                    ? t.aiHookUninstall
                                    : t.aiHookInstall}
                              </button>
                            </div>
                          ))}
                        </div>
                        {hookError ? <p className="update-detail update-detail-error">{hookError}</p> : null}
                      </div>
                    </div>
                  </div>
                </div>
              </Group>
            </>
          ) : section === "sound" ? (
            <>
              <Group title={t.soundGroupMaster}>
                <Field label={t.soundMasterEnable} hint={t.soundMasterHint} inline>
                  <Toggle
                    label={t.soundMasterEnable}
                    checked={config.sound.enabled}
                    onChange={(enabled) => update({ sound: { ...config.sound, enabled } })}
                  />
                </Field>
                <div
                  className="sub-field smart-sub-panel"
                  data-open={config.sound.enabled}
                  inert={!config.sound.enabled}
                >
                  <div className="sub-field-clip">
                    <div className="smart-panel-inner">
                      <Field label={t.soundVolume}>
                        <Slider
                          label={t.soundVolume}
                          value={config.sound.volume}
                          min={0}
                          max={100}
                          before="0%"
                          after="100%"
                          valueText={`${config.sound.volume}%`}
                          onChange={(volume) => update({ sound: { ...config.sound, volume } })}
                        />
                      </Field>
                    </div>
                  </div>
                </div>
              </Group>

              <Group title={t.soundGroupRingtone}>
                <Field label={t.soundRingtonePreset}>
                  <ChoiceGrid<RingtonePreset>
                    label={t.soundRingtonePreset}
                    value={(["aurora", "marimba", "crystal", "custom"].includes(config.sound.callRingtone)
                      ? config.sound.callRingtone
                      : "aurora") as RingtonePreset}
                    options={[
                      { value: "aurora", label: t.soundRingtoneAurora },
                      { value: "marimba", label: t.soundRingtoneMarimba },
                      { value: "crystal", label: t.soundRingtoneCrystal },
                      { value: "custom", label: t.soundRingtoneCustom },
                    ]}
                    onChange={(callRingtone) =>
                      update({ sound: { ...config.sound, callRingtone } })
                    }
                  />
                </Field>

                {config.sound.callRingtone === "custom" && (
                  <div className="sound-custom-box">
                    <label className="clock-field-label" htmlFor="sound-custom-path">
                      {t.soundCustomFile}
                    </label>
                    <div className="inline-input-row">
                      <input
                        id="sound-custom-path"
                        type="text"
                        className="text-input mono"
                        value={config.sound.customRingtonePath}
                        onChange={(e) =>
                          update({
                            sound: { ...config.sound, customRingtonePath: e.target.value },
                          })
                        }
                      />
                      <button
                        type="button"
                        className="push"
                        onClick={() =>
                          pickAudioFile()
                            .then((path) => {
                              if (path) {
                                update({
                                  sound: { ...config.sound, customRingtonePath: path },
                                });
                              }
                            })
                            .catch(() => {})
                        }
                      >
                        {t.soundPickFile}
                      </button>
                    </div>
                  </div>
                )}

                <div className="sound-preview-row">
                  <button
                    type="button"
                    className="push push-primary"
                    disabled={!config.sound.enabled}
                    onClick={() =>
                      previewRingtone(
                        config.sound.callRingtone,
                        config.sound.customRingtonePath,
                        config.sound.volume,
                      ).catch(() => {})
                    }
                  >
                    {t.soundPreview}
                  </button>
                  <button
                    type="button"
                    className="push"
                    onClick={() => stopRingtone().catch(() => {})}
                  >
                    {t.soundStop}
                  </button>
                </div>
              </Group>

              <Group title={t.soundGroupEvents}>
                <Field label={t.soundEventSms} hint={t.soundEventSmsHint} inline>
                  <Toggle
                    label={t.soundEventSms}
                    checked={config.sound.smsSound}
                    onChange={(smsSound) => update({ sound: { ...config.sound, smsSound } })}
                  />
                </Field>
                <Field label={t.soundEventAiDone} hint={t.soundEventAiDoneHint} inline>
                  <Toggle
                    label={t.soundEventAiDone}
                    checked={config.sound.aiDoneSound}
                    onChange={(aiDoneSound) =>
                      update({ sound: { ...config.sound, aiDoneSound } })
                    }
                  />
                </Field>
                <Field label={t.soundEventDrop} hint={t.soundEventDropHint} inline>
                  <Toggle
                    label={t.soundEventDrop}
                    checked={config.sound.dropSound}
                    onChange={(dropSound) => update({ sound: { ...config.sound, dropSound } })}
                  />
                </Field>
              </Group>
            </>
          ) : (
            <>
              <Group title={t.effectsGroup}>
                <Field label={t.effects} hint={t.effectsHint}>
                  <ChoiceGrid<Effects>
                    label={t.effects}
                    columns={3}
                    value={config.effects}
                    options={[
                      { value: "auto", label: t.effectsAuto },
                      { value: "full", label: t.effectsFull },
                      { value: "lite", label: t.effectsLite },
                    ]}
                    onChange={(effects) => update({ effects })}
                  />
                </Field>
              </Group>
              <Group title={t.startupLanguage}>
                <Field label={t.autostart} inline>
                  <Toggle label={t.autostart} checked={autostart} onChange={changeAutostart} />
                </Field>
                <Field label={t.language}>
                  <ChoiceGrid<Language>
                    label={t.language}
                    value={config.language}
                    options={[
                      { value: "auto", label: t.languageAuto },
                      { value: "zh", label: "中文" },
                      { value: "es", label: "Español" },
                      { value: "en", label: "English" },
                    ]}
                    onChange={(language) => update({ language })}
                  />
                </Field>
              </Group>
              <Group title={t.extensionsGroup}>
                <Field label={t.extensionsEnable} hint={t.extensionsEnableHint} inline>
                  <Toggle
                    label={t.extensionsEnable}
                    checked={Boolean(config.extensionsEnabled)}
                    onChange={(extensionsEnabled) => update({ extensionsEnabled })}
                  />
                </Field>
              </Group>
              <Group title={t.updates}>
                <Field label={t.updateSource} hint={t.updateSourceHint}>
                  <ChoiceGrid<UpdateSource>
                    label={t.updateSource}
                    value={config.updateSource ?? "auto"}
                    options={[
                      { value: "auto", label: t.updateSourceAuto },
                      { value: "mirror", label: t.updateSourceMirror },
                      { value: "github", label: t.updateSourceGithub },
                    ]}
                    onChange={(updateSource) => update({ updateSource })}
                  />
                </Field>
                <Field label={t.checkUpdates} hint={t.checkUpdatesHint} inline>
                  <Toggle
                    label={t.checkUpdates}
                    checked={config.checkUpdates}
                    onChange={(checkUpdates) => update({ checkUpdates })}
                  />
                </Field>
                <SubField open={config.checkUpdates} label={t.autoUpdate} hint={t.autoUpdateHint} inline>
                  <Toggle
                    label={t.autoUpdate}
                    checked={config.autoUpdate}
                    onChange={(autoUpdate) => update({ autoUpdate })}
                  />
                </SubField>
                <Field label={t.updatesNow} hint={updateHint(t, updateState, version)} inline>
                  {waiting && updateState.kind !== "installing" ? (
                    <button
                      type="button"
                      className="push push-primary"
                      onClick={() => install(waiting)}
                    >
                      {t.updatesInstall}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="push"
                      disabled={updateState.kind === "checking" || updateState.kind === "installing"}
                      onClick={recheck}
                    >
                      {t.updatesCheck}
                    </button>
                  )}
                </Field>
              </Group>
            </>
          )}
        </div>
      </main>

      <footer className="statusbar">
        <div className={failed ? "status-live is-error" : "status-live"}>
          {failed ? (
            <span role="alert">{t.saveError}</span>
          ) : (
            <>
              <i className="live-dot" aria-hidden="true" />
              {t.changesLive}
            </>
          )}
        </div>
        <div className="status-actions">
          {confirmingReset ? <span className="reset-note">{t.resetConfirmHint}</span> : null}
          <button
            type="button"
            className={confirmingReset ? "reset-button is-confirm" : "reset-button"}
            title={t.resetHint}
            onClick={reset}
          >
            {confirmingReset ? t.resetConfirm : t.reset}
          </button>
          <span className="version">Winova {version}</span>
        </div>
      </footer>
    </div>
  );
}

function updateHint(t: Texts, state: UpdateState, version: string): string {
  switch (state.kind) {
    case "off":
      return t.updatesOff;
    case "checking":
      return t.updatesChecking;
    case "current":
      return t.updatesCurrent.replace("{version}", version);
    case "available":
      return t.updatesAvailable.replace("{version}", state.info.version);
    case "installing":
      return t.updatesInstalling;
    case "installFailed":
      return t.updateInstallError;
    case "error":
      return t.updatesError;
  }
}

function sectionTitle(t: Texts, section: SectionId): string {
  switch (section) {
    case "dock":
      return t.dock;
    case "windows":
      return t.windows;
    case "menubar":
      return t.menuBar;
    case "smart":
      return t.smart;
    case "sound":
      return t.sound;
    case "system":
      return t.system;
  }
}
