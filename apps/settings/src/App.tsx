import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  type AiAssistantConfig,
  type AiProviderPreset,
  type BleDevice,
  type Config,
  type ContentSearchStatus,
  type DockRadius,
  type Effects,
  type HookStatus,
  type Language,
  type McpClientStatus,
  type OtpHelperInfo,
  type PairedBtDevice,
  type PhoneSyncConfig,
  type RingtonePreset,
  type ShellModeStatus,
  type UpdateInfo,
  type UpdateSource,
  DOCK_BOTTOM_GAP,
  ICON_SIZE,
  MAX_MAGNIFIED_SIZE,
  checkUpdate,
  defaultConfig,
  getAgentHookStatuses,
  getAutostart,
  getContentSearchStatus,
  getInitialSection,
  getMcpClientStatuses,
  getShellMode,
  installAgentHook,
  installMcpClient,
  installUpdate,
  listPairedBtDevices,
  loadConfig,
  openLocalDrop,
  openReleaseNotes,
  pickAudioFile,
  previewRingtone,
  revealWindow,
  saveConfig,
  scanBleDevices,
  setAutostart,
  setShellMode,
  stopRingtone,
  triggerOtpHelper,
  uninstallAgentHook,
  uninstallMcpClient,
} from "./config";
import { CardGroup, Disclosure, ModeCards, Reveal, Row, Segmented, Slider, Toggle } from "./controls";
import { ExtensionsPage } from "./ExtensionsPage";
import {
  CloseIcon,
  NavAiIcon,
  NavDockIcon,
  NavExtIcon,
  NavMenuBarIcon,
  NavPhoneIcon,
  NavSoundIcon,
  NavSystemIcon,
  NavWindowsIcon,
  SearchIcon,
  ShellCoexistIcon,
  ShellReplaceIcon,
} from "./icons";

type SectionId =
  | "dock"
  | "menubar"
  | "windows"
  | "sound"
  | "phone"
  | "ai"
  | "extensions"
  | "system";

interface NavGroupDef {
  label: string;
  items: { id: SectionId; label: string; icon: ReactNode }[];
}

const NAV_GROUPS: readonly NavGroupDef[] = [
  {
    label: "偏好设置",
    items: [
      { id: "dock", label: "程序坞", icon: <NavDockIcon /> },
      { id: "menubar", label: "顶栏与灵动岛", icon: <NavMenuBarIcon /> },
      { id: "windows", label: "窗口与动效", icon: <NavWindowsIcon /> },
      { id: "sound", label: "声音", icon: <NavSoundIcon /> },
    ],
  },
  {
    label: "互联与智能体",
    items: [
      { id: "phone", label: "手机互联", icon: <NavPhoneIcon /> },
      { id: "ai", label: "AI 智能体", icon: <NavAiIcon /> },
      { id: "extensions", label: "扩展", icon: <NavExtIcon /> },
    ],
  },
  {
    label: "系统",
    items: [{ id: "system", label: "常规与更新", icon: <NavSystemIcon /> }],
  },
];

interface SearchEntry {
  section: SectionId;
  sectionLabel: string;
  label: string;
  keywords: string;
}

const SEARCH_INDEX: readonly SearchEntry[] = [
  { section: "dock", sectionLabel: "程序坞", label: "外观风格（毛玻璃 / 纯色）", keywords: "毛玻璃 纯色 主题 外观 dock glass" },
  { section: "dock", sectionLabel: "程序坞", label: "主题色（深色 / 浅色）", keywords: "深色 浅色 dark light" },
  { section: "dock", sectionLabel: "程序坞", label: "图标大小与悬停放大", keywords: "尺寸 图标 放大 size magnification" },
  { section: "dock", sectionLabel: "程序坞", label: "自动隐藏与圆角", keywords: "隐藏 圆角 底部间距 图标底板 auto hide radius" },
  { section: "menubar", sectionLabel: "顶栏与灵动岛", label: "显示顶部菜单栏", keywords: "顶栏 菜单栏 自动隐藏 menubar" },
  { section: "menubar", sectionLabel: "顶栏与灵动岛", label: "显示灵动岛", keywords: "灵动岛 音乐 来电 island" },
  { section: "menubar", sectionLabel: "顶栏与灵动岛", label: "时钟与独立时区", keywords: "时钟 时区 时间 clock timezone" },
  { section: "windows", sectionLabel: "窗口与动效", label: "最小化神奇效果", keywords: "最小化 动画 神奇效果 genie" },
  { section: "windows", sectionLabel: "窗口与动效", label: "动效档位与减弱动态效果", keywords: "动效 精简 完整 流畅 motion effects" },
  { section: "sound", sectionLabel: "声音", label: "系统提示音与来电铃声", keywords: "声音 铃声 音量 提示音 sound ringtone" },
  { section: "phone", sectionLabel: "手机互联", label: "原生蓝牙互通（来电 / 通知）", keywords: "蓝牙 来电 短信 通知 hfp map ancs bluetooth" },
  { section: "phone", sectionLabel: "手机互联", label: "局域网闪传与验证码接收", keywords: "闪传 验证码 二维码 剪贴板 手机 drop otp" },
  { section: "phone", sectionLabel: "手机互联", label: "推送手机端验证码工具", keywords: "下载 apk 验证码 工具 扫码" },
  { section: "phone", sectionLabel: "手机互联", label: "蓝牙离开自动锁屏", keywords: "锁屏 近场 rssi ble lock" },
  { section: "ai", sectionLabel: "AI 智能体", label: "智能体状态接入（Claude Code / Codex / OpenCode）", keywords: "claude codex opencode hook agent 智能体" },
  { section: "ai", sectionLabel: "AI 智能体", label: "桌面桥接 MCP（后台操控 / 灵动岛审批）", keywords: "mcp cursor claude codex opencode 审批 焦点 静默" },
  { section: "ai", sectionLabel: "AI 智能体", label: "自定义模型接口", keywords: "api key deepseek openai ollama 模型" },
  { section: "extensions", sectionLabel: "扩展", label: "独立进程扩展系统", keywords: "扩展 插件 小组件 extension" },
  { section: "system", sectionLabel: "常规与更新", label: "运行模式（完整接管 / 兼容共存）", keywords: "接管 共存 explorer shell 模式" },
  { section: "system", sectionLabel: "常规与更新", label: "本地文档全文搜索（SQLite FTS5）", keywords: "全文 内容 搜索 索引 docx pdf xlsx content search" },
  { section: "system", sectionLabel: "常规与更新", label: "开机启动与界面语言", keywords: "开机 启动 语言 autostart language" },
  { section: "system", sectionLabel: "常规与更新", label: "检查更新与镜像源", keywords: "更新 镜像 github 版本 update" },
];

const AI_PROVIDER_DEFAULTS: Record<Exclude<AiProviderPreset, "custom">, { baseUrl: string; model: string }> = {
  deepseek: { baseUrl: "https://api.deepseek.com/v1", model: "deepseek-chat" },
  openai: { baseUrl: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  ollama: { baseUrl: "http://127.0.0.1:11434/v1", model: "qwen2.5:7b" },
};

const TIMEZONE_PRESETS: readonly { offset: number; label: string }[] = [
  { offset: -480, label: "UTC-08:00 洛杉矶" },
  { offset: -300, label: "UTC-05:00 纽约" },
  { offset: 0, label: "UTC+00:00 伦敦" },
  { offset: 60, label: "UTC+01:00 巴黎 / 柏林" },
  { offset: 480, label: "UTC+08:00 北京 / 上海" },
  { offset: 540, label: "UTC+09:00 东京 / 首尔" },
  { offset: 600, label: "UTC+10:00 悉尼" },
];

const pad2 = (n: number) => String(n).padStart(2, "0");

function formatShownTime(deltaMin: number): string {
  const d = new Date(Date.now() + deltaMin * 60000);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())} ${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())}`;
}

function wallStringToUtcDeltaMinutes(val: string): number {
  const [d, tm] = val.split("T");
  if (!d || !tm) return 0;
  const [y, m, day] = d.split("-").map(Number);
  const [hh, mm] = tm.split(":").map(Number);
  if (![y, m, day, hh, mm].every(Number.isFinite)) return 0;
  return Math.round((Date.UTC(y, m - 1, day, hh, mm, 0) - Date.now()) / 60000);
}

function utcDeltaMinutesToWallString(deltaMin: number): string {
  const shown = new Date(Date.now() + deltaMin * 60000);
  return `${shown.getUTCFullYear()}-${pad2(shown.getUTCMonth() + 1)}-${pad2(shown.getUTCDate())}T${pad2(shown.getUTCHours())}:${pad2(shown.getUTCMinutes())}`;
}

function generatePairingToken(): string {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const bytes = new Uint8Array(8);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => alphabet[b % alphabet.length]).join("");
}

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

type UpdateState =
  | { kind: "off" }
  | { kind: "checking" }
  | { kind: "current" }
  | { kind: "available"; info: UpdateInfo }
  | { kind: "installing"; info: UpdateInfo; progress: number | null }
  | { kind: "installFailed"; info: UpdateInfo }
  | { kind: "error" };

const SAVE_DELAY_MS = 60;
const RESET_CONFIRM_MS = 4000;

function renderInlineMarkdown(text: string): ReactNode[] {
  const parts: ReactNode[] = [];
  const regex = /(\*\*[^*]+\*\*|`[^`]+`)/g;
  let last = 0;
  let match: RegExpExecArray | null;
  let key = 0;
  while ((match = regex.exec(text)) !== null) {
    if (match.index > last) {
      parts.push(text.slice(last, match.index));
    }
    const token = match[0];
    if (token.startsWith("**") && token.endsWith("**")) {
      parts.push(<strong key={key++}>{token.slice(2, -2)}</strong>);
    } else if (token.startsWith("`") && token.endsWith("`")) {
      parts.push(
        <code key={key++} className="upd-code">
          {token.slice(1, -1)}
        </code>,
      );
    }
    last = match.index + token.length;
  }
  if (last < text.length) {
    parts.push(text.slice(last));
  }
  return parts;
}

function ChangelogView({ markdown }: { markdown: string }) {
  const trimmed = markdown.trim();
  if (!trimmed) {
    return (
      <p className="upd-p">
        本次版本包含新功能与稳定性修复，点击左下角「在 GitHub 查看」可浏览完整发布说明。
      </p>
    );
  }
  const lines = trimmed.split(/\r?\n/);
  const blocks: ReactNode[] = [];
  let bullets: string[] = [];
  let idx = 0;

  const flushBullets = () => {
    if (bullets.length === 0) return;
    blocks.push(
      <ul key={`ul-${idx++}`} className="upd-ul">
        {bullets.map((b, i) => (
          <li key={i} className="upd-li">
            {renderInlineMarkdown(b)}
          </li>
        ))}
      </ul>,
    );
    bullets = [];
  };

  for (const raw of lines) {
    const line = raw.trim();
    if (!line || line === "---") {
      flushBullets();
      continue;
    }
    if (line.startsWith("### ") || line.startsWith("## ") || line.startsWith("# ")) {
      flushBullets();
      const title = line.replace(/^#{1,3}\s+/, "");
      blocks.push(
        <h4 key={`h-${idx++}`} className="upd-h">
          {renderInlineMarkdown(title)}
        </h4>,
      );
    } else if (line.startsWith("- ") || line.startsWith("* ")) {
      bullets.push(line.slice(2).trim());
    } else {
      flushBullets();
      blocks.push(
        <p key={`p-${idx++}`} className="upd-p">
          {renderInlineMarkdown(line)}
        </p>,
      );
    }
  }
  flushBullets();
  return <>{blocks}</>;
}

function formatPublishDate(raw: string | null): string | null {
  if (!raw) return null;
  const datePart = raw.slice(0, 10);
  return /^\d{4}-\d{2}-\d{2}$/.test(datePart) ? datePart : null;
}

export function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [shellMode, setShellModeState] = useState<ShellModeStatus>({ mode: "replace", explorerRunning: false });
  const [shellBusy, setShellBusy] = useState(false);
  const [shellMsg, setShellMsg] = useState<string | null>(null);
  const [section, setSection] = useState<SectionId>("dock");
  const [search, setSearch] = useState("");
  const [failed, setFailed] = useState(false);
  const [version, setVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateState>({ kind: "checking" });
  const [updateModalOpen, setUpdateModalOpen] = useState(false);
  const [confirmingReset, setConfirmingReset] = useState(false);
  const [customDraft, setCustomDraft] = useState<string | null>(null);
  const [showApiKey, setShowApiKey] = useState(false);

  const [pairedBtDevices, setPairedBtDevices] = useState<PairedBtDevice[] | null>(null);
  const [btLoading, setBtLoading] = useState(false);
  const [bleDevices, setBleDevices] = useState<BleDevice[] | null>(null);
  const [bleScanning, setBleScanning] = useState(false);
  const [otpBusy, setOtpBusy] = useState(false);
  const [otpResult, setOtpResult] = useState<OtpHelperInfo | null>(null);
  const [otpError, setOtpError] = useState<string | null>(null);
  const [hookStatuses, setHookStatuses] = useState<HookStatus[]>([]);
  const [hookBusy, setHookBusy] = useState<string | null>(null);
  const [hookError, setHookError] = useState<string | null>(null);
  const [mcpStatuses, setMcpStatuses] = useState<McpClientStatus[]>([]);
  const [mcpBusy, setMcpBusy] = useState<string | null>(null);
  const [mcpError, setMcpError] = useState<string | null>(null);
  const [contentStatus, setContentStatus] = useState<ContentSearchStatus | null>(null);

  const pending = useRef<Config | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const resetTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let alive = true;
    // Unblock first paint immediately with fast config read; run process/registry
    // queries and remote update check asynchronously after paint.
    loadConfig()
      .then((loaded) => {
        if (!alive) return;
        setConfig(loaded);
        // Reveal the hidden window only after React paints the first real frame
        // so there is zero white flash or resize flicker.
        window.requestAnimationFrame(() => {
          window.requestAnimationFrame(() => {
            void revealWindow().catch(() => {});
          });
        });
        if (!loaded.checkUpdates) {
          setUpdateState({ kind: "off" });
          return;
        }
        window.setTimeout(() => {
          if (!alive) return;
          checkUpdate()
            .then((found) => {
              if (!alive) return;
              if (found) {
                setUpdateState({ kind: "available", info: found });
                setUpdateModalOpen(true);
              } else {
                setUpdateState({ kind: "current" });
              }
            })
            .catch(() => alive && setUpdateState({ kind: "error" }));
        }, 300);
      })
      .catch(() => alive && setFailed(true));

    getAutostart().then((starts) => alive && setAutostartState(starts)).catch(() => {});
    getShellMode().then((mode) => alive && setShellModeState(mode)).catch(() => {});

    getVersion().then((v) => alive && setVersion(v)).catch(() => {});
    getInitialSection()
      .then((initial) => {
        if (!alive || !initial) return;
        const mapped = initial === "smart" ? "phone" : initial;
        if (["dock", "menubar", "windows", "sound", "phone", "ai", "extensions", "system"].includes(mapped)) {
          setSection(mapped as SectionId);
        }
      })
      .catch(() => {});

    const unlistenProgress = listen<{ downloaded: number; total: number | null }>("update-progress", ({ payload }) => {
      const share = payload.total ? Math.min(payload.downloaded / payload.total, 1) : null;
      setUpdateState((s) => (s.kind === "installing" ? { ...s, progress: share } : s));
    });
    const unlistenNav = listen<string>("navigate-section", ({ payload }) => {
      const mapped = payload === "smart" ? "phone" : payload;
      if (["dock", "menubar", "windows", "sound", "phone", "ai", "extensions", "system"].includes(mapped)) {
        setSection(mapped as SectionId);
        setSearch("");
      }
    });
    return () => {
      alive = false;
      unlistenProgress.then((u) => u()).catch(() => {});
      unlistenNav.then((u) => u()).catch(() => {});
    };
  }, []);

  const flush = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    const next = pending.current;
    pending.current = null;
    if (next) void saveConfig(next);
  }, []);

  useEffect(() => {
    const onHide = () => flush();
    window.addEventListener("blur", onHide);
    window.addEventListener("beforeunload", onHide);
    return () => {
      window.removeEventListener("blur", onHide);
      window.removeEventListener("beforeunload", onHide);
      flush();
      window.clearTimeout(resetTimer.current);
    };
  }, [flush]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (search) {
          setSearch("");
        } else {
          flush();
          void getCurrentWindow().close();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [flush, search]);

  useEffect(() => {
    if (section === "ai") {
      getAgentHookStatuses().then(setHookStatuses).catch(() => {});
      getMcpClientStatuses().then(setMcpStatuses).catch(() => {});
    }
    if (section === "system") {
      getContentSearchStatus().then(setContentStatus).catch(() => {});
    }
  }, [section]);

  useEffect(() => {
    if (section === "phone" && config?.btSync.enabled && pairedBtDevices === null && !btLoading) {
      setBtLoading(true);
      listPairedBtDevices()
        .then(setPairedBtDevices)
        .catch(() => setPairedBtDevices([]))
        .finally(() => setBtLoading(false));
    }
  }, [section, config?.btSync.enabled, pairedBtDevices, btLoading]);

  const update = useCallback(
    (patch: Partial<Config>) => {
      setConfig((cur) => {
        if (!cur) return cur;
        const next: Config = { ...cur, ...patch };
        if (next.magnifiedSize < next.iconSize) {
          next.magnifiedSize = next.iconSize;
        }
        pending.current = next;
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(flush, SAVE_DELAY_MS);
        return next;
      });
    },
    [flush],
  );

  const updatePhoneSync = useCallback(
    (patch: Partial<PhoneSyncConfig>) => {
      if (!config) return;
      const merged: PhoneSyncConfig = { ...config.phoneSync, ...patch };
      if (merged.enabled && !merged.token.trim()) {
        merged.token = generatePairingToken();
      }
      update({ phoneSync: merged });
    },
    [config, update],
  );

  const updateAi = useCallback(
    (patch: Partial<AiAssistantConfig>) => {
      if (!config) return;
      update({ aiAssistant: { ...config.aiAssistant, ...patch } });
    },
    [config, update],
  );

  const searchHits = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return [];
    return SEARCH_INDEX.filter(
      (item) =>
        item.label.toLowerCase().includes(q) ||
        item.sectionLabel.toLowerCase().includes(q) ||
        item.keywords.toLowerCase().includes(q),
    );
  }, [search]);

  const handleClose = () => {
    flush();
    void getCurrentWindow().close();
  };

  const handleShellMode = async (mode: "replace" | "coexist") => {
    if (shellBusy || shellMode.mode === mode) return;
    setShellBusy(true);
    setShellMsg(null);
    try {
      const updated = await setShellMode(mode);
      setShellModeState(updated);
      setShellMsg(mode === "replace" ? "已设为完整接管，下次登录生效。" : "已切回兼容共存模式，下次登录生效。");
    } catch (e) {
      setShellMsg(String(e));
    } finally {
      setShellBusy(false);
    }
  };

  const handleTriggerOtp = async () => {
    if (!config) return;
    if (!config.phoneSync.enabled) {
      updatePhoneSync({ enabled: true });
      setOtpError("已开启局域网服务，请等待 1 秒后再点击「扫码获取」。");
      return;
    }
    setOtpBusy(true);
    setOtpError(null);
    try {
      const info = await triggerOtpHelper(config.phoneSync.port);
      setOtpResult(info);
    } catch (e) {
      setOtpError(String(e));
    } finally {
      setOtpBusy(false);
    }
  };

  const handleCheckUpdate = () => {
    setUpdateState({ kind: "checking" });
    checkUpdate()
      .then((found) => {
        if (found) {
          setUpdateState({ kind: "available", info: found });
          setUpdateModalOpen(true);
        } else {
          setUpdateState({ kind: "current" });
        }
      })
      .catch(() => setUpdateState({ kind: "error" }));
  };

  const handleInstallUpdate = () => {
    if (updateState.kind !== "available" && updateState.kind !== "installFailed") return;
    const info = updateState.info;
    setUpdateState({ kind: "installing", info, progress: null });
    installUpdate().catch(() => setUpdateState({ kind: "installFailed", info }));
  };

  const handleReset = () => {
    if (!confirmingReset) {
      setConfirmingReset(true);
      window.clearTimeout(resetTimer.current);
      resetTimer.current = window.setTimeout(() => setConfirmingReset(false), RESET_CONFIRM_MS);
      return;
    }
    window.clearTimeout(resetTimer.current);
    setConfirmingReset(false);
    defaultConfig().then((fresh) => {
      pending.current = null;
      window.clearTimeout(timer.current);
      setConfig(fresh);
      void saveConfig(fresh);
    });
  };

  if (failed) {
    return (
      <div className="shell">
        <div className="s-center-msg" style={{ gridColumn: "1 / -1" }}>
          无法读取 Winova 配置文件。
        </div>
      </div>
    );
  }

  if (!config) {
    return <div className="shell" />;
  }

  const updateStatusText = (() => {
    switch (updateState.kind) {
      case "off":
        return "已关闭自动检查";
      case "checking":
        return "正在检查…";
      case "current":
        return "已是最新版本";
      case "available":
        return `发现新版本 v${updateState.info.version}`;
      case "installing":
        return updateState.progress !== null
          ? `正在下载 ${Math.round(updateState.progress * 100)}%`
          : "正在下载更新…";
      case "installFailed":
        return "下载失败，请切换更新源后重试";
      case "error":
        return "检查失败，请稍后重试";
    }
  })();

  return (
    <div className="shell">
      {/* Left Sidebar: full-pill search + neutral monochrome nav */}
      <aside className="sidebar">
        <div className="search-wrap">
          <span className="search-icon">
            <SearchIcon />
          </span>
          <input
            type="text"
            className="search-input"
            placeholder="搜索设置"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          {search ? (
            <button type="button" className="search-clear" onClick={() => setSearch("")} aria-label="清除搜索">
              ×
            </button>
          ) : null}
        </div>

        <nav className="nav-groups" aria-label="设置分类">
          {NAV_GROUPS.map((grp) => (
            <div className="nav-group" key={grp.label}>
              <div className="nav-group-label">{grp.label}</div>
              {grp.items.map((item) => {
                const active = !search && section === item.id;
                const hasDot = item.id === "system" && updateState.kind === "available";
                return (
                  <button
                    key={item.id}
                    type="button"
                    className={active ? "nav-item is-active" : "nav-item"}
                    onClick={() => {
                      setSection(item.id);
                      setSearch("");
                    }}
                  >
                    {item.icon}
                    <span>{item.label}</span>
                    {hasDot ? <span className="nav-dot" /> : null}
                  </button>
                );
              })}
            </div>
          ))}
        </nav>
      </aside>

      {/* Right Content Area: locked window (no drag region), single top-right close button */}
      <main className="main">
        <div className="drag-strip">
          <button type="button" className="close-btn" onClick={handleClose} aria-label="关闭设置">
            <CloseIcon />
          </button>
        </div>

        <div className="pane-scroll">
          <div className="pane-inner">
            {search.trim() ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">搜索结果</h1>
                  <p className="page-desc">匹配「{search.trim()}」的设置项。</p>
                </header>
                <CardGroup>
                  {searchHits.length === 0 ? (
                    <div className="s-row">
                      <span className="s-row-hint">没有找到相关设置项。</span>
                    </div>
                  ) : (
                    searchHits.map((hit) => (
                      <button
                        key={`${hit.section}-${hit.label}`}
                        type="button"
                        className="s-search-hit"
                        onClick={() => {
                          setSection(hit.section);
                          setSearch("");
                        }}
                      >
                        <span className="s-row-label">{hit.label}</span>
                        <span className="s-search-sec">{hit.sectionLabel}</span>
                      </button>
                    ))
                  )}
                </CardGroup>
              </>
            ) : section === "dock" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">程序坞</h1>
                  <p className="page-desc">调整程序坞的外观材质、图标尺寸和交互行为。</p>
                </header>

                <section className="s-group">
                  <h3 className="s-group-title">外观材质</h3>
                  <ModeCards
                    label="外观材质"
                    value={config.glassBlur ? "glass" : "solid"}
                    options={[
                      {
                        value: "glass",
                        title: "毛玻璃",
                        desc: "实时采样桌面背景，与壁纸自然融合。",
                      },
                      {
                        value: "solid",
                        title: "纯色卡片",
                        desc: "高对比度不透明底板，边缘更锐利。",
                      },
                    ]}
                    onChange={(v) => update({ glassBlur: v === "glass" })}
                  />
                </section>

                <CardGroup title="基础设置">
                  <Row label="主题风格">
                    <Segmented
                      label="主题风格"
                      value={config.dark ? "dark" : "light"}
                      options={[
                        { value: "light", label: "浅色" },
                        { value: "dark", label: "深色" },
                      ]}
                      onChange={(v) => update({ dark: v === "dark" })}
                    />
                  </Row>
                  <Row label="悬停放大" hint="指针经过图标时平滑放大">
                    <Toggle
                      label="悬停放大"
                      checked={config.magnification}
                      onChange={(magnification) => update({ magnification })}
                    />
                  </Row>
                  <Reveal open={config.magnification}>
                    <Row label="放大后尺寸">
                      <Slider
                        label="放大后尺寸"
                        min={config.iconSize}
                        max={MAX_MAGNIFIED_SIZE}
                        value={config.magnifiedSize}
                        valueText={`${config.magnifiedSize} px`}
                        onChange={(magnifiedSize) => update({ magnifiedSize })}
                      />
                    </Row>
                  </Reveal>
                  <Row label="自动隐藏" hint="闲置时收起，指针触底时滑出">
                    <Toggle
                      label="自动隐藏"
                      checked={config.autoHide}
                      onChange={(autoHide) => update({ autoHide })}
                    />
                  </Row>
                  <Row label="圆角风格">
                    <Segmented<DockRadius>
                      label="圆角风格"
                      value={config.dockRadius}
                      options={[
                        { value: "small", label: "紧凑" },
                        { value: "medium", label: "标准" },
                        { value: "large", label: "胶囊" },
                      ]}
                      onChange={(dockRadius) => update({ dockRadius })}
                    />
                  </Row>

                  <Disclosure label="更多尺寸与图标选项">
                    <Row label="图标大小">
                      <Slider
                        label="图标大小"
                        min={ICON_SIZE.min}
                        max={ICON_SIZE.max}
                        value={config.iconSize}
                        valueText={`${config.iconSize} px`}
                        onChange={(iconSize) => update({ iconSize })}
                      />
                    </Row>
                    <Row label="底部间距">
                      <Slider
                        label="底部间距"
                        min={DOCK_BOTTOM_GAP.min}
                        max={DOCK_BOTTOM_GAP.max}
                        value={config.dockBottomGap}
                        valueText={`${config.dockBottomGap} px`}
                        onChange={(dockBottomGap) => update({ dockBottomGap })}
                      />
                    </Row>
                    <Row label="统一图标底板" hint="为不规则应用图标补齐圆角底板">
                      <Toggle
                        label="统一图标底板"
                        checked={config.iconBackplate}
                        onChange={(iconBackplate) => update({ iconBackplate })}
                      />
                    </Row>
                    <Row label="启动时跳动动画">
                      <Toggle
                        label="启动时跳动动画"
                        checked={config.bounceOnOpen}
                        onChange={(bounceOnOpen) => update({ bounceOnOpen })}
                      />
                    </Row>
                    <Row label="运行指示点">
                      <Toggle
                        label="运行指示点"
                        checked={config.showIndicators}
                        onChange={(showIndicators) => update({ showIndicators })}
                      />
                    </Row>
                    <Row label="显示最近使用的应用">
                      <Toggle
                        label="显示最近使用的应用"
                        checked={config.showRecents}
                        onChange={(showRecents) => update({ showRecents })}
                      />
                    </Row>
                  </Disclosure>
                </CardGroup>
              </>
            ) : section === "menubar" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">顶栏与灵动岛</h1>
                  <p className="page-desc">控制顶部状态栏、灵动岛胶囊和时钟显示。</p>
                </header>

                <CardGroup title="显示">
                  <Row label="显示顶部菜单栏">
                    <Toggle
                      label="显示顶部菜单栏"
                      checked={config.menuBar}
                      onChange={(menuBar) => update({ menuBar })}
                    />
                  </Row>
                  <Reveal open={config.menuBar}>
                    <Row label="自动隐藏顶部菜单栏">
                      <Toggle
                        label="自动隐藏顶部菜单栏"
                        checked={config.menuBarAutoHide}
                        onChange={(menuBarAutoHide) => update({ menuBarAutoHide })}
                      />
                    </Row>
                  </Reveal>
                  <Row label="显示灵动岛" hint="统一承载音乐播放、来电提醒、验证码与智能体状态">
                    <Toggle
                      label="显示灵动岛"
                      checked={config.dynamicIsland}
                      onChange={(dynamicIsland) => update({ dynamicIsland })}
                    />
                  </Row>
                </CardGroup>

                <CardGroup title="时钟">
                  <Row label="与系统时区同步" hint="关闭后可独立设置顶栏与时钟小组件的显示时间">
                    <Toggle
                      label="与系统时区同步"
                      checked={config.clockSyncSystem}
                      onChange={(clockSyncSystem) => update({ clockSyncSystem })}
                    />
                  </Row>
                  <Reveal open={!config.clockSyncSystem}>
                    <Row label="时间模式">
                      <Segmented
                        label="时间模式"
                        value={config.clockMode}
                        options={[
                          { value: "timezone", label: "指定时区" },
                          { value: "custom", label: "自定义时间" },
                        ]}
                        onChange={(clockMode) => update({ clockMode })}
                      />
                    </Row>
                    {config.clockMode === "timezone" ? (
                      <Row label="显示时区">
                        <select
                          className="s-select"
                          value={config.clockUtcOffsetMinutes}
                          onChange={(e) => update({ clockUtcOffsetMinutes: Number(e.target.value) })}
                        >
                          {TIMEZONE_PRESETS.map((z) => (
                            <option key={z.offset} value={z.offset}>
                              {z.label}
                            </option>
                          ))}
                        </select>
                      </Row>
                    ) : (
                      <Row
                        label="设定显示时间"
                        hint={`当前显示：${formatShownTime(config.clockCustomOffsetMinutes)}`}
                      >
                        <input
                          type="datetime-local"
                          className="s-input"
                          value={customDraft ?? utcDeltaMinutesToWallString(config.clockCustomOffsetMinutes)}
                          onChange={(e) => {
                            const val = e.target.value;
                            setCustomDraft(val);
                            update({ clockCustomOffsetMinutes: wallStringToUtcDeltaMinutes(val) });
                          }}
                        />
                      </Row>
                    )}
                  </Reveal>
                </CardGroup>
              </>
            ) : section === "windows" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">窗口与动效</h1>
                  <p className="page-desc">管理窗口最小化效果与全局动画性能预算。</p>
                </header>

                <CardGroup title="窗口">
                  <Row label="最小化神奇效果" hint="最小化窗口时收缩飞入程序坞">
                    <Toggle
                      label="最小化神奇效果"
                      checked={config.genie}
                      onChange={(genie) => update({ genie })}
                    />
                  </Row>
                  <Row label="在程序坞中显示已最小化的窗口">
                    <Toggle
                      label="在程序坞中显示已最小化的窗口"
                      checked={config.showMinimized}
                      onChange={(showMinimized) => update({ showMinimized })}
                    />
                  </Row>
                </CardGroup>

                <CardGroup title="动效">
                  <Row label="减弱动态效果" hint="跳过弹性动画，切为即时切换">
                    <Toggle
                      label="减弱动态效果"
                      checked={config.reduceMotion}
                      onChange={(reduceMotion) => update({ reduceMotion })}
                    />
                  </Row>
                  <Row label="视觉特效档位">
                    <Segmented<Effects>
                      label="视觉特效档位"
                      value={config.effects}
                      options={[
                        { value: "auto", label: "自动" },
                        { value: "full", label: "完整" },
                        { value: "lite", label: "精简" },
                      ]}
                      onChange={(effects) => update({ effects })}
                    />
                  </Row>
                </CardGroup>
              </>
            ) : section === "sound" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">声音</h1>
                  <p className="page-desc">配置来电提醒铃声和各场景提示音。</p>
                </header>

                <CardGroup title="主控">
                  <Row label="启用提示音">
                    <Toggle
                      label="启用提示音"
                      checked={config.sound.enabled}
                      onChange={(enabled) => update({ sound: { ...config.sound, enabled } })}
                    />
                  </Row>
                  <Reveal open={config.sound.enabled}>
                    <Row label="音量">
                      <Slider
                        label="提示音音量"
                        min={0}
                        max={100}
                        value={config.sound.volume}
                        valueText={`${config.sound.volume}%`}
                        onChange={(volume) => update({ sound: { ...config.sound, volume } })}
                      />
                    </Row>
                    <Row label="来电铃声">
                      <Segmented<RingtonePreset>
                        label="来电铃声"
                        value={(config.sound.callRingtone as RingtonePreset) || "aurora"}
                        options={[
                          { value: "aurora", label: "极光" },
                          { value: "marimba", label: "木琴" },
                          { value: "crystal", label: "清铃" },
                          { value: "custom", label: "自定义" },
                        ]}
                        onChange={(callRingtone) => update({ sound: { ...config.sound, callRingtone } })}
                      />
                    </Row>
                    <Row label="铃声试听">
                      <button
                        type="button"
                        className="s-btn"
                        onClick={() =>
                          void previewRingtone(
                            config.sound.callRingtone,
                            config.sound.customRingtonePath,
                            config.sound.volume,
                          )
                        }
                      >
                        试听
                      </button>
                      <button type="button" className="s-btn" onClick={() => void stopRingtone()}>
                        停止
                      </button>
                      {config.sound.callRingtone === "custom" ? (
                        <button
                          type="button"
                          className="s-btn"
                          onClick={() =>
                            void pickAudioFile().then((p) => {
                              if (p) update({ sound: { ...config.sound, customRingtonePath: p } });
                            })
                          }
                        >
                          选择音频
                        </button>
                      ) : null}
                    </Row>
                    <Disclosure label="分场景提示音">
                      <Row label="收到短信验证码">
                        <Toggle
                          label="收到短信验证码"
                          checked={config.sound.smsSound}
                          onChange={(smsSound) => update({ sound: { ...config.sound, smsSound } })}
                        />
                      </Row>
                      <Row label="智能体任务完成">
                        <Toggle
                          label="智能体任务完成"
                          checked={config.sound.aiDoneSound}
                          onChange={(aiDoneSound) => update({ sound: { ...config.sound, aiDoneSound } })}
                        />
                      </Row>
                      <Row label="文件传输完成">
                        <Toggle
                          label="文件传输完成"
                          checked={config.sound.dropSound}
                          onChange={(dropSound) => update({ sound: { ...config.sound, dropSound } })}
                        />
                      </Row>
                    </Disclosure>
                  </Reveal>
                </CardGroup>
              </>
            ) : section === "phone" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">手机互联</h1>
                  <p className="page-desc">通过原生蓝牙与局域网同步来电、验证码和文件。</p>
                </header>

                <CardGroup title="蓝牙与局域网">
                  <Row label="原生蓝牙互通" hint="免装手机 App，同步来电与通知">
                    <Toggle
                      label="原生蓝牙互通"
                      checked={config.btSync.enabled}
                      onChange={(enabled) => update({ btSync: { ...config.btSync, enabled } })}
                    />
                  </Row>
                  <Reveal open={config.btSync.enabled}>
                    <Disclosure label="蓝牙设备与协议设置">
                      <Row label="已配对手机" stack>
                        <div className="s-dev-list">
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                            <span className="s-row-hint">
                              {config.btSync.deviceName || "自动匹配已连接手机"}
                            </span>
                            <button
                              type="button"
                              className="s-btn"
                              disabled={btLoading}
                              onClick={() => {
                                setBtLoading(true);
                                listPairedBtDevices()
                                  .then(setPairedBtDevices)
                                  .catch(() => setPairedBtDevices([]))
                                  .finally(() => setBtLoading(false));
                              }}
                            >
                              {btLoading ? "刷新中…" : "刷新设备"}
                            </button>
                          </div>
                          {(pairedBtDevices ?? []).map((dev) => (
                            <button
                              key={dev.addressHex}
                              type="button"
                              className={config.btSync.deviceAddress === dev.address ? "s-dev-row is-sel" : "s-dev-row"}
                              onClick={() =>
                                update({
                                  btSync: { ...config.btSync, deviceAddress: dev.address, deviceName: dev.name },
                                })
                              }
                            >
                              <span>{dev.name}</span>
                              <span className="s-val">{dev.addressHex}</span>
                            </button>
                          ))}
                        </div>
                      </Row>
                      <Row label="来电提醒（HFP）">
                        <Toggle
                          label="HFP"
                          checked={config.btSync.hfpCalls}
                          onChange={(hfpCalls) => update({ btSync: { ...config.btSync, hfpCalls } })}
                        />
                      </Row>
                      <Row label="短信验证码（MAP）">
                        <Toggle
                          label="MAP"
                          checked={config.btSync.mapSms}
                          onChange={(mapSms) => update({ btSync: { ...config.btSync, mapSms } })}
                        />
                      </Row>
                      <Row label="iPhone 通知（ANCS）">
                        <Toggle
                          label="ANCS"
                          checked={config.btSync.ancsNotifications}
                          onChange={(ancsNotifications) =>
                            update({ btSync: { ...config.btSync, ancsNotifications } })
                          }
                        />
                      </Row>
                      <Row label="通讯录姓名匹配（PBAP）">
                        <Toggle
                          label="PBAP"
                          checked={config.btSync.pbapContacts}
                          onChange={(pbapContacts) => update({ btSync: { ...config.btSync, pbapContacts } })}
                        />
                      </Row>
                    </Disclosure>
                  </Reveal>

                  <Row label="局域网闪传与验证码接收" hint="扫码互传文件、接收手机转发的验证码">
                    <Toggle
                      label="局域网闪传与验证码接收"
                      checked={config.phoneSync.enabled}
                      onChange={(enabled) => updatePhoneSync({ enabled })}
                    />
                  </Row>

                  <Reveal open={config.phoneSync.enabled}>
                    <Row
                      label="推送手机端验证码工具"
                      hint="自动下载开源转发包并弹出二维码，手机扫码直接安装配置"
                    >
                      <button
                        type="button"
                        className="s-btn"
                        disabled={otpBusy}
                        onClick={() => void handleTriggerOtp()}
                      >
                        {otpBusy ? "准备中…" : "扫码获取"}
                      </button>
                      <button
                        type="button"
                        className="s-btn"
                        onClick={() => void openLocalDrop(config.phoneSync.port)}
                      >
                        打开闪传页
                      </button>
                    </Row>
                    {otpError ? <div className="s-note s-error">{otpError}</div> : null}
                    {otpResult ? (
                      <div className="s-note">
                        二维码已弹出至桌面。手机扫码即可获取{otpResult.apkCached ? `（${otpResult.apkFileName} 已缓存）` : "配置页"}。
                      </div>
                    ) : null}

                    <Disclosure label="端口、配对码与剪贴板设置">
                      <Row label="收到验证码自动复制">
                        <Toggle
                          label="收到验证码自动复制"
                          checked={config.phoneSync.smsAutoCopy}
                          onChange={(smsAutoCopy) => updatePhoneSync({ smsAutoCopy })}
                        />
                      </Row>
                      <Row label="允许双向文字剪贴板">
                        <Toggle
                          label="双向剪贴板"
                          checked={config.phoneSync.clipboardSync}
                          onChange={(clipboardSync) => updatePhoneSync({ clipboardSync })}
                        />
                      </Row>
                      <Row label="局域网端口">
                        <input
                          type="number"
                          className="s-input"
                          style={{ width: 110, minWidth: 110 }}
                          value={config.phoneSync.port}
                          onChange={(e) => {
                            const p = Number(e.target.value);
                            if (p >= 1024 && p <= 65535) updatePhoneSync({ port: p });
                          }}
                        />
                      </Row>
                      <Row label="配对密钥">
                        <span className="s-val">{config.phoneSync.token || "未生成"}</span>
                        <button
                          type="button"
                          className="s-btn"
                          onClick={() => updatePhoneSync({ token: generatePairingToken() })}
                        >
                          重置
                        </button>
                      </Row>
                    </Disclosure>
                  </Reveal>
                </CardGroup>

                <CardGroup title="安全">
                  <Row label="离开自动锁屏" hint="蓝牙手机远离工位后自动锁定电脑">
                    <Toggle
                      label="离开自动锁屏"
                      checked={config.bleLock.enabled}
                      onChange={(enabled) => update({ bleLock: { ...config.bleLock, enabled } })}
                    />
                  </Row>
                  <Reveal open={config.bleLock.enabled}>
                    <Disclosure label="绑定设备与灵敏度">
                      <Row label="目标蓝牙设备" stack>
                        <div className="s-dev-list">
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                            <span className="s-row-hint">{config.bleLock.deviceName || "尚未绑定设备"}</span>
                            <button
                              type="button"
                              className="s-btn"
                              disabled={bleScanning}
                              onClick={() => {
                                setBleScanning(true);
                                scanBleDevices()
                                  .then(setBleDevices)
                                  .catch(() => setBleDevices([]))
                                  .finally(() => setBleScanning(false));
                              }}
                            >
                              {bleScanning ? "扫描中…" : "扫描附近设备"}
                            </button>
                          </div>
                          {(bleDevices ?? []).map((dev) => (
                            <button
                              key={dev.addressHex}
                              type="button"
                              className={config.bleLock.deviceAddress === dev.address ? "s-dev-row is-sel" : "s-dev-row"}
                              onClick={() =>
                                update({
                                  bleLock: { ...config.bleLock, deviceAddress: dev.address, deviceName: dev.name },
                                })
                              }
                            >
                              <span>{dev.name}</span>
                              <span className="s-val">{dev.rssi} dBm</span>
                            </button>
                          ))}
                        </div>
                      </Row>
                      <Row label="触发信号阈值">
                        <Slider
                          label="信号阈值"
                          min={-95}
                          max={-50}
                          value={config.bleLock.rssiThreshold}
                          valueText={`${config.bleLock.rssiThreshold} dBm`}
                          onChange={(rssiThreshold) => update({ bleLock: { ...config.bleLock, rssiThreshold } })}
                        />
                      </Row>
                      <Row label="离开确认时长">
                        <Slider
                          label="离开时长"
                          min={5}
                          max={60}
                          value={config.bleLock.awaySeconds}
                          valueText={`${config.bleLock.awaySeconds} 秒`}
                          onChange={(awaySeconds) => update({ bleLock: { ...config.bleLock, awaySeconds } })}
                        />
                      </Row>
                    </Disclosure>
                  </Reveal>
                </CardGroup>
              </>
            ) : section === "ai" ? (
              <>
                <header className="page-header">
                  <h1 className="page-title">AI 智能体</h1>
                  <p className="page-desc">接入本地 AI 智能体，在灵动岛实时展示运行与完成状态。</p>
                </header>

                <CardGroup title="智能体状态接入">
                  {hookStatuses.length === 0 ? (
                    <Row label="未检测到本机命令行智能体" hint="安装 Claude Code、Codex 或 OpenCode 后可在此一键接入">
                      <button
                        type="button"
                        className="s-btn"
                        onClick={() => getAgentHookStatuses().then(setHookStatuses).catch(() => {})}
                      >
                        重新检测
                      </button>
                    </Row>
                  ) : (
                    hookStatuses.map((h) => (
                      <Row
                        key={h.tool}
                        label={hookToolLabel(h.tool)}
                        hint={h.detected ? (h.installed ? "已接入灵动岛状态回报" : "已检测到，点击接入") : "未安装"}
                      >
                        <button
                          type="button"
                          className="s-btn"
                          disabled={!h.detected || hookBusy === h.tool}
                          onClick={async () => {
                            setHookBusy(h.tool);
                            setHookError(null);
                            try {
                              const next = h.installed
                                ? await uninstallAgentHook(h.tool)
                                : await installAgentHook(h.tool);
                              setHookStatuses(next);
                            } catch (e) {
                              setHookError(String(e));
                            } finally {
                              setHookBusy(null);
                            }
                          }}
                        >
                          {hookBusy === h.tool ? "处理中…" : h.installed ? "移除" : "接入"}
                        </button>
                      </Row>
                    ))
                  )}
                  {hookError ? <div className="s-note s-error">{hookError}</div> : null}
                </CardGroup>

                <CardGroup title="桌面桥接（MCP）">
                  <Row
                    label="高风险操作需灵动岛审批"
                    hint="Agent 触发删除、发送、支付等敏感动作前弹出确认卡"
                  >
                    <Toggle
                      label="高风险操作需灵动岛审批"
                      checked={config.agentBridge?.approvalRequired ?? true}
                      onChange={(approvalRequired) =>
                        update({
                          agentBridge: {
                            approvalRequired,
                            focusShield: config.agentBridge?.focusShield ?? true,
                          },
                        })
                      }
                    />
                  </Row>
                  <Row
                    label="后台操控不抢占焦点"
                    hint="通过 UI Automation 静默读树与截图，不夺舍物理鼠标"
                  >
                    <Toggle
                      label="后台操控不抢占焦点"
                      checked={config.agentBridge?.focusShield ?? true}
                      onChange={(focusShield) =>
                        update({
                          agentBridge: {
                            approvalRequired: config.agentBridge?.approvalRequired ?? true,
                            focusShield,
                          },
                        })
                      }
                    />
                  </Row>
                  <Disclosure label="一键配置 MCP 客户端">
                    {mcpStatuses.length === 0 ? (
                      <Row label="未检测到本机 MCP 客户端" hint="支持 Claude Code、Codex、OpenCode 与 Cursor">
                        <button
                          type="button"
                          className="s-btn"
                          onClick={() => getMcpClientStatuses().then(setMcpStatuses).catch((e) => setMcpError(String(e)))}
                        >
                          重新检测
                        </button>
                      </Row>
                    ) : (
                      mcpStatuses.map((m) => (
                        <Row
                          key={m.client}
                          label={
                            m.client === "claude"
                              ? "Claude Code"
                              : m.client === "codex"
                                ? "Codex"
                                : m.client === "opencode"
                                  ? "OpenCode"
                                  : m.client === "cursor"
                                    ? "Cursor"
                                    : m.client
                          }
                          hint={m.configured ? "已写入 winova-mcp 配置" : m.exists ? "已检测到，点击一键写入" : "未安装（可预写入配置）"}
                        >
                          <button
                            type="button"
                            className="s-btn"
                            disabled={mcpBusy === m.client}
                            onClick={async () => {
                              setMcpBusy(m.client);
                              setMcpError(null);
                              try {
                                const next = m.configured
                                  ? await uninstallMcpClient(m.client)
                                  : await installMcpClient(m.client);
                                setMcpStatuses(next);
                              } catch (e) {
                                setMcpError(String(e));
                              } finally {
                                setMcpBusy(null);
                              }
                            }}
                          >
                            {mcpBusy === m.client ? "处理中…" : m.configured ? "移除" : "接入"}
                          </button>
                        </Row>
                      ))
                    )}
                    {mcpError ? <div className="s-note s-error">{mcpError}</div> : null}
                  </Disclosure>
                </CardGroup>

                <CardGroup title="模型能力">
                  <Row label="启用 AI 辅助" hint="用于批量内容重命名与剪贴板处理">
                    <Toggle
                      label="启用 AI 辅助"
                      checked={config.aiAssistant.enabled}
                      onChange={(enabled) => updateAi({ enabled })}
                    />
                  </Row>
                  <Reveal open={config.aiAssistant.enabled}>
                    <Disclosure label="自定义模型接口（BYOK）">
                      <Row label="服务商">
                        <Segmented<AiProviderPreset>
                          label="服务商"
                          value={(config.aiAssistant.provider as AiProviderPreset) || "deepseek"}
                          options={[
                            { value: "deepseek", label: "DeepSeek" },
                            { value: "openai", label: "OpenAI" },
                            { value: "ollama", label: "Ollama" },
                            { value: "custom", label: "自定义" },
                          ]}
                          onChange={(provider) => {
                            if (provider === "custom") {
                              updateAi({ provider });
                            } else {
                              const d = AI_PROVIDER_DEFAULTS[provider];
                              updateAi({ provider, baseUrl: d.baseUrl, model: d.model });
                            }
                          }}
                        />
                      </Row>
                      <Row label="接口地址">
                        <input
                          type="text"
                          className="s-input"
                          value={config.aiAssistant.baseUrl}
                          onChange={(e) => updateAi({ baseUrl: e.target.value })}
                        />
                      </Row>
                      <Row label="模型名称">
                        <input
                          type="text"
                          className="s-input"
                          value={config.aiAssistant.model}
                          onChange={(e) => updateAi({ model: e.target.value })}
                        />
                      </Row>
                      <Row label="API Key">
                        <input
                          type={showApiKey ? "text" : "password"}
                          className="s-input"
                          value={config.aiAssistant.apiKey}
                          onChange={(e) => updateAi({ apiKey: e.target.value })}
                        />
                        <button type="button" className="s-btn" onClick={() => setShowApiKey((v) => !v)}>
                          {showApiKey ? "隐藏" : "显示"}
                        </button>
                      </Row>
                    </Disclosure>
                  </Reveal>
                </CardGroup>
              </>
            ) : section === "extensions" ? (
              <ExtensionsPage
                extensionsEnabled={config.extensionsEnabled}
                onToggleGlobal={(extensionsEnabled) => update({ extensionsEnabled })}
              />
            ) : (
              <>
                <header className="page-header">
                  <h1 className="page-title">常规与更新</h1>
                  <p className="page-desc">切换桌面运行模式、启动行为与版本更新源。</p>
                </header>

                <section className="s-group">
                  <h3 className="s-group-title">运行模式</h3>
                  <ModeCards
                    label="运行模式"
                    value={shellMode.mode}
                    disabled={shellBusy}
                    options={[
                      {
                        value: "replace",
                        title: "完整接管",
                        desc: "由 Winova 接管桌面与外壳服务，不驻留资源管理器，更省内存、响应更快。",
                        icon: <ShellReplaceIcon />,
                      },
                      {
                        value: "coexist",
                        title: "兼容共存",
                        desc: "保留 Windows 资源管理器运行，适合排查极少数旧软件兼容问题时临时回退。",
                        icon: <ShellCoexistIcon />,
                      },
                    ]}
                    onChange={(m) => void handleShellMode(m)}
                  />
                  {shellMsg ? <div className="s-row-hint">{shellMsg}</div> : null}
                </section>

                <CardGroup title="文档内容搜索">
                  <Row
                    label="本地文档全文检索"
                    hint={
                      config.contentSearch?.enabled
                        ? contentStatus?.running
                          ? contentStatus.scanning
                            ? `正在增量建立索引（已索引 ${contentStatus.indexed} 份文档）`
                            : `已索引 ${contentStatus.indexed} 份文档，可在 Win+S 中使用「in:关键词」或直接搜索正文`
                          : "已开启，等待索引子进程就绪（支持 Word / PPT / Excel / PDF / 文本）"
                        : "按需索引桌面、文档与下载中的文档正文，关闭时零进程、零内存占用"
                    }
                  >
                    <Toggle
                      label="本地文档全文检索"
                      checked={config.contentSearch?.enabled ?? false}
                      onChange={(enabled) => {
                        update({
                          contentSearch: {
                            enabled,
                            extraRoots: config.contentSearch?.extraRoots ?? [],
                          },
                        });
                        window.setTimeout(() => {
                          getContentSearchStatus().then(setContentStatus).catch(() => {});
                        }, 1200);
                      }}
                    />
                  </Row>
                </CardGroup>

                <CardGroup title="启动与语言">
                  <Row label="开机自动启动">
                    <Toggle
                      label="开机自动启动"
                      checked={autostart}
                      onChange={(enabled) => {
                        setAutostartState(enabled);
                        void setAutostart(enabled).catch(() => setAutostartState(!enabled));
                      }}
                    />
                  </Row>
                  <Row label="界面语言">
                    <Segmented<Language>
                      label="界面语言"
                      value={config.language}
                      options={[
                        { value: "auto", label: "跟随系统" },
                        { value: "zh", label: "中文" },
                        { value: "en", label: "English" },
                        { value: "es", label: "Español" },
                      ]}
                      onChange={(language) => update({ language })}
                    />
                  </Row>
                </CardGroup>

                <CardGroup title="更新与版本">
                  <Row label="下载源">
                    <Segmented<UpdateSource>
                      label="下载源"
                      value={config.updateSource}
                      options={[
                        { value: "auto", label: "自动" },
                        { value: "mirror", label: "国内镜像" },
                        { value: "github", label: "GitHub" },
                      ]}
                      onChange={(updateSource) => update({ updateSource })}
                    />
                  </Row>
                  <Row label="自动检查更新">
                    <Toggle
                      label="自动检查更新"
                      checked={config.checkUpdates}
                      onChange={(checkUpdates) => update({ checkUpdates })}
                    />
                  </Row>
                  <Row label="当前版本" hint={updateStatusText}>
                    <span className="s-val">{version ? `v${version}` : "—"}</span>
                    {updateState.kind === "available" ||
                    updateState.kind === "installing" ||
                    updateState.kind === "installFailed" ? (
                      <>
                        <button
                          type="button"
                          className="s-btn"
                          onClick={() => setUpdateModalOpen(true)}
                        >
                          更新详情
                        </button>
                        <button
                          type="button"
                          className="s-btn is-primary"
                          disabled={updateState.kind === "installing"}
                          onClick={handleInstallUpdate}
                        >
                          {updateState.kind === "installing" ? "正在下载…" : "立即更新"}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="s-btn"
                        disabled={updateState.kind === "checking"}
                        onClick={handleCheckUpdate}
                      >
                        检查更新
                      </button>
                    )}
                  </Row>
                  <Disclosure label="重置">
                    <Row label="恢复默认设置" hint="将所有外观与功能选项还原为出厂默认值">
                      <button
                        type="button"
                        className={confirmingReset ? "s-btn is-danger" : "s-btn"}
                        onClick={handleReset}
                      >
                        {confirmingReset ? "再次点击确认重置" : "恢复默认"}
                      </button>
                    </Row>
                  </Disclosure>
                </CardGroup>
              </>
            )}
          </div>
        </div>
      </main>

      {updateModalOpen &&
      (updateState.kind === "available" ||
        updateState.kind === "installing" ||
        updateState.kind === "installFailed") ? (
        <div
          className="upd-overlay"
          role="dialog"
          aria-modal="true"
          aria-label="发现新版本"
          onClick={(e) => {
            if (e.target === e.currentTarget && updateState.kind !== "installing") {
              setUpdateModalOpen(false);
            }
          }}
        >
          <div className="upd-modal">
            <div className="upd-head">
              <div>
                <div className="upd-title-row">
                  <h2 className="upd-title">发现新版本</h2>
                  <span className="upd-ver-pill">v{updateState.info.version}</span>
                </div>
                <p className="upd-sub">
                  {version ? `当前 v${version} → v${updateState.info.version}` : `v${updateState.info.version}`}
                  {formatPublishDate(updateState.info.publishedAt)
                    ? ` · 发布于 ${formatPublishDate(updateState.info.publishedAt)}`
                    : ""}
                </p>
              </div>
              <button
                type="button"
                className="close-btn"
                aria-label="关闭更新面板"
                disabled={updateState.kind === "installing"}
                onClick={() => setUpdateModalOpen(false)}
              >
                <svg viewBox="0 0 12 12" width="11" height="11" aria-hidden="true">
                  <path
                    d="M2.2 2.2 9.8 9.8M9.8 2.2 2.2 9.8"
                    stroke="currentColor"
                    strokeWidth="1.4"
                    strokeLinecap="round"
                  />
                </svg>
              </button>
            </div>

            <div className="upd-body">
              <ChangelogView markdown={updateState.info.changelog} />
            </div>

            {updateState.kind === "installing" ? (
              <div className="upd-progress-wrap">
                <div className="upd-progress-track">
                  <div
                    className="upd-progress-fill"
                    style={{
                      width:
                        updateState.progress !== null
                          ? `${Math.round(updateState.progress * 100)}%`
                          : "35%",
                    }}
                  />
                </div>
                <span className="upd-progress-txt">
                  {updateState.progress !== null
                    ? `正在下载安装包 ${Math.round(updateState.progress * 100)}%`
                    : "正在连接镜像源下载安装包…"}
                </span>
              </div>
            ) : updateState.kind === "installFailed" ? (
              <div className="upd-err">下载失败，请尝试在「常规与更新」切换国内镜像 / GitHub 源后重试。</div>
            ) : null}

            <div className="upd-foot">
              <div>
                {updateState.info.notes ? (
                  <button
                    type="button"
                    className="s-btn"
                    onClick={() => void openReleaseNotes(updateState.info.notes!)}
                  >
                    在 GitHub 查看
                  </button>
                ) : null}
              </div>
              <div className="upd-foot-actions">
                <button
                  type="button"
                  className="s-btn"
                  disabled={updateState.kind === "installing"}
                  onClick={() => setUpdateModalOpen(false)}
                >
                  稍后提醒
                </button>
                <button
                  type="button"
                  className="s-btn is-primary"
                  disabled={updateState.kind === "installing"}
                  onClick={handleInstallUpdate}
                >
                  {updateState.kind === "installing"
                    ? updateState.progress !== null
                      ? `下载中 ${Math.round(updateState.progress * 100)}%`
                      : "下载中…"
                    : updateState.kind === "installFailed"
                      ? "重试下载"
                      : "立即下载并更新"}
                </button>
              </div>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
