import { useEffect, useMemo, useRef, useState } from "react";
import {
  type ExtensionRecord,
  importLocalExtension,
  listInstalledExtensions,
  pickPreviewBackground,
  saveExtensionPreview,
  setExtensionDevWatch,
  setExtensionEnabled,
  uninstallExtension,
} from "./config";
import { CardGroup, Disclosure, Row, Toggle } from "./controls";
import { SearchIcon } from "./icons";

type ExtTab = "market" | "installed";
type ExtCategory = "all" | "theme" | "widget" | "utility" | "ai" | "system";
type StyleTag = "all" | "液态玻璃" | "深色" | "浅色" | "冷色调" | "暖色调";
type BgPreset = "aurora" | "gallery" | "oled" | "custom";

type ShowcasePart =
  | "menubar"
  | "dock"
  | "clock"
  | "occupancy"
  | "weather"
  | "calendar"
  | "music"
  | "battery"
  | "screen_time"
  | "context_menu"
  | "custom_widget";

const SHOWCASE_PARTS: readonly { id: ShowcasePart; label: string }[] = [
  { id: "menubar", label: "顶栏与灵动岛" },
  { id: "dock", label: "程序坞" },
  { id: "clock", label: "时钟" },
  { id: "occupancy", label: "系统占用" },
  { id: "weather", label: "天气" },
  { id: "calendar", label: "日历" },
  { id: "music", label: "音乐" },
  { id: "battery", label: "设备电量" },
  { id: "screen_time", label: "使用时长" },
  { id: "context_menu", label: "右键菜单" },
  { id: "custom_widget", label: "自定义小组件" },
];

const CATEGORIES: readonly { id: ExtCategory; label: string }[] = [
  { id: "all", label: "全部" },
  { id: "theme", label: "美化主题" },
  { id: "widget", label: "桌面小组件" },
  { id: "utility", label: "效率工具" },
  { id: "ai", label: "AI 与智能体" },
  { id: "system", label: "系统增强" },
];

const STYLE_TAGS: readonly { id: StyleTag; label: string; dot?: string }[] = [
  { id: "all", label: "不限" },
  { id: "液态玻璃", label: "液态玻璃" },
  { id: "深色", label: "深色", dot: "#14161a" },
  { id: "浅色", label: "浅色", dot: "#f3f4f6" },
  { id: "冷色调", label: "冷色调", dot: "#5b8ec9" },
  { id: "暖色调", label: "暖色调", dot: "#c9966b" },
];

interface CatalogEntry {
  id: string;
  name: string;
  version: string;
  category: Exclude<ExtCategory, "all">;
  description: string;
  author: string;
  license: string;
  tags: string[];
  glyph: string;
  themeVariant?: "glass" | "matte";
  surfaces: string[];
}

const CATALOG: readonly CatalogEntry[] = [
  {
    id: "winova.theme.liquid-aurora",
    name: "液态玻璃 · 极光折射",
    version: "1.0.0",
    category: "theme",
    description: "高光双层描边 + 实时背景模糊，适合搭配彩图壁纸展示液态玻璃质感。",
    author: "Winova 官方",
    license: "AGPL-3.0",
    tags: ["液态玻璃", "深色", "冷色调"],
    glyph: "◐",
    themeVariant: "glass",
    surfaces: ["theme"],
  },
  {
    id: "winova.theme.porcelain-minimal",
    name: "素瓷实体 · 极简工业",
    version: "1.0.0",
    category: "theme",
    description: "无模糊哑光卡片 + 超细字重排版，干净高对比的日间实体桌面体验。",
    author: "Winova 官方",
    license: "AGPL-3.0",
    tags: ["浅色", "暖色调"],
    glyph: "◯",
    themeVariant: "matte",
    surfaces: ["theme"],
  },
  {
    id: "winova.ext.pomodoro",
    name: "番茄专注钟",
    version: "1.2.0",
    category: "widget",
    description: "独立进程桌面倒计时小组件，结束时联动顶栏灵动岛发出提醒。",
    author: "Winova 社区",
    license: "MIT",
    tags: ["深色", "液态玻璃"],
    glyph: "◎",
    surfaces: ["widget", "island"],
  },
  {
    id: "winova.ext.lyrics",
    name: "桌面悬浮歌词",
    version: "0.9.4",
    category: "widget",
    description: "轻量逐字滚动歌词小组件，自动识别网易云音乐与 Spotify。",
    author: "Winova 社区",
    license: "MIT",
    tags: ["液态玻璃", "深色"],
    glyph: "♫",
    surfaces: ["widget"],
  },
  {
    id: "winova.ext.converter",
    name: "汇率与单位速算",
    version: "1.1.0",
    category: "utility",
    description: "直接接入 Win+S 超级搜索框，支持多币种与常用工程单位即时换算。",
    author: "Winova 社区",
    license: "MIT",
    tags: ["浅色", "深色"],
    glyph: "⇌",
    surfaces: ["command"],
  },
  {
    id: "winova.ext.github-pr",
    name: "GitHub PR 看板",
    version: "0.8.2",
    category: "ai",
    description: "跟踪待审 Pull Request 与 CI 状态，变更时自动推送到灵动岛。",
    author: "Winova 社区",
    license: "MIT",
    tags: ["深色", "冷色调"],
    glyph: "✦",
    surfaces: ["widget", "island"],
  },
];

function normalizeCategory(raw: string, surfaces: string[]): Exclude<ExtCategory, "all"> {
  const low = raw.trim().toLowerCase();
  if (low === "theme") return "theme";
  if (low === "widget") return "widget";
  if (low === "ai" || low === "agent") return "ai";
  if (low === "system") return "system";
  if (low === "utility" || low === "tool") return "utility";
  if (surfaces.includes("widget")) return "widget";
  return "utility";
}

function categoryLabel(cat: Exclude<ExtCategory, "all">): string {
  return CATEGORIES.find((c) => c.id === cat)?.label ?? "效率工具";
}

function drawRoundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const rad = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.arcTo(x + w, y, x + w, y + h, rad);
  ctx.arcTo(x + w, y + h, x, y + h, rad);
  ctx.arcTo(x, y + h, x, y, rad);
  ctx.arcTo(x, y, x + w, y, rad);
  ctx.closePath();
}

function renderStandardPreviewCanvas(
  canvas: HTMLCanvasElement,
  bgPreset: BgPreset,
  bgImage: HTMLImageElement | null,
  parts: readonly ShowcasePart[],
  isLightTheme: boolean,
  extName: string,
) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const W = 1280;
  const H = 720;
  canvas.width = W;
  canvas.height = H;

  // 1. Background (author-chosen wallpaper or preset)
  if (bgPreset === "custom" && bgImage && bgImage.complete && bgImage.naturalWidth > 0) {
    const scale = Math.max(W / bgImage.naturalWidth, H / bgImage.naturalHeight);
    const dw = bgImage.naturalWidth * scale;
    const dh = bgImage.naturalHeight * scale;
    ctx.drawImage(bgImage, (W - dw) / 2, (H - dh) / 2, dw, dh);
  } else if (bgPreset === "gallery") {
    const g = ctx.createLinearGradient(0, 0, W, H);
    g.addColorStop(0, "#dcdfe5");
    g.addColorStop(1, "#bfc6d0");
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, W, H);
  } else if (bgPreset === "oled") {
    ctx.fillStyle = "#0b0d11";
    ctx.fillRect(0, 0, W, H);
  } else {
    const base = ctx.createLinearGradient(0, 0, W, H);
    base.addColorStop(0, "#0f1c31");
    base.addColorStop(1, "#101420");
    ctx.fillStyle = base;
    ctx.fillRect(0, 0, W, H);
    const g1 = ctx.createRadialGradient(260, 170, 20, 260, 170, 540);
    g1.addColorStop(0, "rgba(86, 172, 245, 0.56)");
    g1.addColorStop(1, "rgba(86, 172, 245, 0)");
    ctx.fillStyle = g1;
    ctx.fillRect(0, 0, W, H);
    const g2 = ctx.createRadialGradient(1040, 560, 20, 1040, 560, 520);
    g2.addColorStop(0, "rgba(130, 96, 224, 0.45)");
    g2.addColorStop(1, "rgba(130, 96, 224, 0)");
    ctx.fillStyle = g2;
    ctx.fillRect(0, 0, W, H);
  }

  const glassFill = isLightTheme ? "rgba(247, 248, 250, 0.92)" : "rgba(255, 255, 255, 0.14)";
  const glassStroke = isLightTheme ? "rgba(18, 22, 28, 0.12)" : "rgba(255, 255, 255, 0.30)";
  const ink = isLightTheme ? "#16181d" : "#f4f6fa";
  const subInk = isLightTheme ? "rgba(22, 24, 29, 0.58)" : "rgba(244, 246, 250, 0.68)";

  // 2. Top Menu Bar & Dynamic Island
  if (parts.includes("menubar")) {
    ctx.fillStyle = isLightTheme ? "rgba(255,255,255,0.68)" : "rgba(16,18,24,0.42)";
    ctx.fillRect(0, 0, W, 44);
    ctx.fillStyle = ink;
    ctx.font = '600 18px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
    ctx.fillText("Winova", 32, 29);
    ctx.textAlign = "right";
    ctx.font = '500 16px "Segoe UI Variable Text", sans-serif';
    ctx.fillText("14:42", W - 32, 28);
    ctx.textAlign = "left";

    // Dynamic Island
    drawRoundedRect(ctx, W / 2 - 122, 6, 244, 38, 19);
    ctx.fillStyle = "#0b0d12";
    ctx.fill();
    ctx.strokeStyle = "rgba(255,255,255,0.16)";
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.beginPath();
    ctx.arc(W / 2 - 96, 25, 11, 0, Math.PI * 2);
    ctx.fillStyle = "#38bdf8";
    ctx.fill();
    ctx.fillStyle = "#f4f6fa";
    ctx.font = '500 14px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
    ctx.fillText("正在播放 · Midnight", W / 2 - 76, 30);
  }

  // 3. Selected Desktop Widgets (auto-laid out in crisp centered grid!)
  const widgetOrder: ShowcasePart[] = [
    "clock",
    "occupancy",
    "weather",
    "calendar",
    "music",
    "battery",
    "screen_time",
    "custom_widget",
  ];
  const chosenWidgets = widgetOrder.filter((p) => parts.includes(p)).slice(0, 4);
  if (chosenWidgets.length > 0) {
    const cardW = 248;
    const cardH = 248;
    const gap = 28;
    const totalW = chosenWidgets.length * cardW + (chosenWidgets.length - 1) * gap;
    const startX = (W - totalW) / 2;
    const startY = parts.includes("dock") ? 176 : 220;

    chosenWidgets.forEach((wk, i) => {
      const x = startX + i * (cardW + gap);
      const y = startY;
      drawRoundedRect(ctx, x, y, cardW, cardH, 30);
      ctx.fillStyle = glassFill;
      ctx.fill();
      ctx.strokeStyle = glassStroke;
      ctx.lineWidth = 1.6;
      ctx.stroke();

      ctx.fillStyle = subInk;
      ctx.font = '500 16px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
      const titleMap: Record<string, string> = {
        clock: "时钟 · 北京",
        occupancy: "系统占用",
        weather: "天气 · 晴",
        calendar: "日历 · 一月",
        music: "音乐",
        battery: "设备电量",
        screen_time: "使用时长",
        custom_widget: extName || "自定义小组件",
      };
      ctx.fillText(titleMap[wk] ?? wk, x + 24, y + 40);

      ctx.fillStyle = ink;
      if (wk === "clock") {
        ctx.font = '200 62px "Segoe UI Variable Display", sans-serif';
        ctx.fillText("14:42", x + 24, y + 150);
      } else if (wk === "weather") {
        ctx.font = '200 68px "Segoe UI Variable Display", sans-serif';
        ctx.fillText("22°", x + 24, y + 156);
      } else if (wk === "occupancy" || wk === "battery") {
        ctx.beginPath();
        ctx.arc(x + cardW / 2, y + 144, 54, 0, Math.PI * 2);
        ctx.strokeStyle = isLightTheme ? "rgba(0,0,0,0.10)" : "rgba(255,255,255,0.18)";
        ctx.lineWidth = 14;
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(x + cardW / 2, y + 144, 54, -Math.PI / 2, Math.PI * 0.65);
        ctx.strokeStyle = wk === "occupancy" ? "#34d399" : "#38bdf8";
        ctx.lineWidth = 14;
        ctx.stroke();
      } else if (wk === "calendar") {
        ctx.font = '300 72px "Segoe UI Variable Display", sans-serif';
        ctx.fillText("2", x + 24, y + 162);
      } else if (wk === "screen_time") {
        ctx.font = '300 42px "Segoe UI Variable Display", "Microsoft YaHei UI", sans-serif';
        ctx.fillText("3h 18m", x + 24, y + 146);
      } else {
        ctx.font = '500 22px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
        ctx.fillText(wk === "music" ? "Anyma" : "Live Widget", x + 24, y + 146);
      }

      // Centered macOS-style caption underneath card
      ctx.textAlign = "center";
      ctx.fillStyle = "rgba(0,0,0,0.45)";
      ctx.font = '500 16px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
      const cap = (titleMap[wk] ?? wk).split(" · ")[0];
      ctx.fillText(cap, x + cardW / 2, y + cardH + 29);
      ctx.fillStyle = isLightTheme && bgPreset === "gallery" ? "#1e2128" : "#f4f6fa";
      ctx.fillText(cap, x + cardW / 2, y + cardH + 28);
      ctx.textAlign = "left";
    });
  }

  // 4. Context Menu showcase (optional)
  if (parts.includes("context_menu")) {
    const mx = W - 270;
    const my = 96;
    drawRoundedRect(ctx, mx, my, 210, 178, 14);
    ctx.fillStyle = isLightTheme ? "rgba(248,249,252,0.95)" : "rgba(26,28,34,0.92)";
    ctx.fill();
    ctx.strokeStyle = glassStroke;
    ctx.lineWidth = 1.2;
    ctx.stroke();
    drawRoundedRect(ctx, mx + 8, my + 8, 194, 34, 8);
    ctx.fillStyle = isLightTheme ? "rgba(0,0,0,0.06)" : "rgba(255,255,255,0.10)";
    ctx.fill();
    ctx.fillStyle = ink;
    ctx.font = '400 15px "Segoe UI Variable Text", "Microsoft YaHei UI", sans-serif';
    ["打开", "显示简介", "整理桌面…", "扩展设置"].forEach((t, idx) => {
      ctx.fillText(t, mx + 22, my + 31 + idx * 40);
    });
  }

  // 5. Floating Dock
  if (parts.includes("dock")) {
    const dockW = 460;
    const dockH = 74;
    const dx = (W - dockW) / 2;
    const dy = H - dockH - 24;
    drawRoundedRect(ctx, dx, dy, dockW, dockH, 24);
    ctx.fillStyle = glassFill;
    ctx.fill();
    ctx.strokeStyle = glassStroke;
    ctx.lineWidth = 1.5;
    ctx.stroke();
    const colors = ["#3b82f6", "#10b981", "#f59e0b", "#8b5cf6", "#ec4899", "#e5e7eb"];
    colors.forEach((col, i) => {
      drawRoundedRect(ctx, dx + 26 + i * 70, dy + 13, 48, 48, 13);
      ctx.fillStyle = col;
      ctx.fill();
    });
  }
}

export function ExtensionsPage(props: {
  extensionsEnabled: boolean;
  onToggleGlobal: (enabled: boolean) => void;
}) {
  const [tab, setTab] = useState<ExtTab>("market");
  const [query, setQuery] = useState("");
  const [filterOpen, setFilterOpen] = useState(false);
  const [category, setCategory] = useState<ExtCategory>("all");
  const [styleTag, setStyleTag] = useState<StyleTag>("all");
  const [installed, setInstalled] = useState<ExtensionRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selectedFrom, setSelectedFrom] = useState<ExtTab>("market");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Developer 1280x720 Standard Preview Studio state
  const [bgPreset, setBgPreset] = useState<BgPreset>("aurora");
  const [customBgUrl, setCustomBgUrl] = useState<string | null>(null);
  const [customBgImg, setCustomBgImg] = useState<HTMLImageElement | null>(null);
  const [previewParts, setPreviewParts] = useState<ShowcasePart[]>([
    "menubar",
    "dock",
    "clock",
    "occupancy",
  ]);
  const [previewLight, setPreviewLight] = useState(false);
  const studioCanvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    listInstalledExtensions().then(setInstalled).catch(() => {});
  }, []);

  useEffect(() => {
    if (!customBgUrl) {
      setCustomBgImg(null);
      return;
    }
    const img = new Image();
    img.onload = () => setCustomBgImg(img);
    img.src = customBgUrl;
  }, [customBgUrl]);

  const installedById = useMemo(() => {
    const map = new Map<string, ExtensionRecord>();
    for (const item of installed) map.set(item.id, item);
    return map;
  }, [installed]);

  const selectedInstalled = selectedId ? installedById.get(selectedId) ?? null : null;
  const selectedCatalog = selectedId ? CATALOG.find((c) => c.id === selectedId) ?? null : null;

  useEffect(() => {
    if (!selectedInstalled || !studioCanvasRef.current) return;
    renderStandardPreviewCanvas(
      studioCanvasRef.current,
      bgPreset,
      customBgImg,
      previewParts,
      previewLight,
      selectedInstalled.name,
    );
  }, [selectedInstalled, bgPreset, customBgImg, previewParts, previewLight]);

  const matchesFilter = (
    name: string,
    desc: string,
    cat: Exclude<ExtCategory, "all">,
    tags: string[],
  ) => {
    if (category !== "all" && cat !== category) return false;
    if (styleTag !== "all" && !tags.includes(styleTag)) return false;
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      name.toLowerCase().includes(q) ||
      desc.toLowerCase().includes(q) ||
      tags.some((t) => t.toLowerCase().includes(q))
    );
  };

  const marketThemes = CATALOG.filter(
    (c) => c.category === "theme" && matchesFilter(c.name, c.description, c.category, c.tags),
  );
  const marketFunctional = CATALOG.filter(
    (c) => c.category !== "theme" && matchesFilter(c.name, c.description, c.category, c.tags),
  );
  const filteredInstalled = installed.filter((ext) =>
    matchesFilter(
      ext.name,
      ext.description,
      normalizeCategory(ext.category, ext.surfaces),
      ext.tags,
    ),
  );

  const handleImport = async () => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const next = await importLocalExtension();
      if (next) {
        setInstalled(next);
        setTab("installed");
        setNotice("已导入本地扩展，点击该扩展可开启开发热重载或生成标准预览图。");
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleSavePreview = async (id: string) => {
    if (!studioCanvasRef.current) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const dataUrl = studioCanvasRef.current.toDataURL("image/png");
      const next = await saveExtensionPreview(id, dataUrl);
      setInstalled(next);
      setNotice("已导出标准 1280×720 预览图并写入扩展目录 preview.png。");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const togglePart = (part: ShowcasePart) => {
    setPreviewParts((cur) =>
      cur.includes(part) ? cur.filter((p) => p !== part) : [...cur, part],
    );
  };

  // ---------------- Detail & Developer Sub-page (Cleanly hidden inside click) ----------------
  if (selectedId && (selectedInstalled || selectedCatalog)) {
    const title = selectedInstalled?.name ?? selectedCatalog?.name ?? selectedId;
    const version = selectedInstalled?.version ?? selectedCatalog?.version ?? "1.0.0";
    const desc = selectedInstalled?.description ?? selectedCatalog?.description ?? "";
    const tags = selectedInstalled?.tags ?? selectedCatalog?.tags ?? [];
    const cat = selectedInstalled
      ? normalizeCategory(selectedInstalled.category, selectedInstalled.surfaces)
      : selectedCatalog?.category ?? "utility";
    const previewUrl = selectedInstalled?.previewDataUrl ?? null;

    return (
      <>
        <button
          type="button"
          className="ext-back"
          onClick={() => {
            setSelectedId(null);
            setNotice(null);
            setError(null);
          }}
        >
          ‹ 返回{selectedFrom === "installed" ? "已安装" : "扩展市场"}
        </button>

        <div className="ext-detail-head">
          <div>
            <h1 className="page-title" style={{ fontSize: 22 }}>
              {title}
            </h1>
            <p className="page-desc" style={{ marginTop: 4 }}>
              v{version} · {categoryLabel(cat)}
              {tags.length > 0 ? ` · ${tags.join(" / ")}` : ""}
            </p>
          </div>
          <div className="s-row-ctl">
            {selectedInstalled ? (
              <button
                type="button"
                className="s-btn is-danger"
                disabled={busy}
                onClick={async () => {
                  setBusy(true);
                  setError(null);
                  try {
                    const next = await uninstallExtension(selectedInstalled.id);
                    setInstalled(next);
                    setSelectedId(null);
                  } catch (e) {
                    setError(String(e));
                  } finally {
                    setBusy(false);
                  }
                }}
              >
                卸载
              </button>
            ) : (
              <button
                type="button"
                className="s-btn is-primary"
                onClick={() => void handleImport()}
              >
                + 导入本地包
              </button>
            )}
          </div>
        </div>

        {previewUrl ? (
          <div className="ext-detail-shot">
            <img src={previewUrl} alt={title} />
          </div>
        ) : selectedCatalog?.themeVariant ? (
          <div className="ext-detail-shot">
            <ThemeMiniShot variant={selectedCatalog.themeVariant} tall />
          </div>
        ) : null}

        {selectedInstalled ? (
          <CardGroup title="运行与开发">
            <Row label="启用扩展" hint="关闭后立即终止扩展独立进程，零内存占用">
              <Toggle
                label="启用扩展"
                checked={selectedInstalled.enabled}
                onChange={async (enabled) => {
                  try {
                    const next = await setExtensionEnabled(selectedInstalled.id, enabled);
                    setInstalled(next);
                  } catch (e) {
                    setError(String(e));
                  }
                }}
              />
            </Row>
            <Row label="开发热重载" hint="监听扩展目录文件改动，保存后 1 秒内自动刷新桌面画布">
              <Toggle
                label="开发热重载"
                checked={selectedInstalled.devWatch}
                onChange={async (enabled) => {
                  try {
                    const next = await setExtensionDevWatch(selectedInstalled.id, enabled);
                    setInstalled(next);
                  } catch (e) {
                    setError(String(e));
                  }
                }}
              />
            </Row>
            <Disclosure label="生成标准预览图（1280×720 · 自选背景与组件）">
              <div className="ext-studio">
                <div className="ext-studio-line">
                  <span className="ext-filter-lbl">背景</span>
                  {(
                    [
                      ["aurora", "极光深海（测液态玻璃）"],
                      ["gallery", "素灰画廊（测浅色实体）"],
                      ["oled", "纯黑 OLED"],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      className={bgPreset === id ? "ext-chip is-on" : "ext-chip"}
                      onClick={() => setBgPreset(id)}
                    >
                      {label}
                    </button>
                  ))}
                  <button
                    type="button"
                    className={bgPreset === "custom" ? "ext-chip is-on" : "ext-chip"}
                    onClick={async () => {
                      try {
                        const url = await pickPreviewBackground();
                        if (url) {
                          setCustomBgUrl(url);
                          setBgPreset("custom");
                        }
                      } catch (e) {
                        setError(String(e));
                      }
                    }}
                  >
                    {customBgUrl ? "更换自定义背景…" : "上传自定义背景图…"}
                  </button>
                </div>

                <div className="ext-studio-line">
                  <span className="ext-filter-lbl">质感</span>
                  <button
                    type="button"
                    className={!previewLight ? "ext-chip is-on" : "ext-chip"}
                    onClick={() => setPreviewLight(false)}
                  >
                    液态玻璃 / 深色
                  </button>
                  <button
                    type="button"
                    className={previewLight ? "ext-chip is-on" : "ext-chip"}
                    onClick={() => setPreviewLight(true)}
                  >
                    实体浅色
                  </button>
                </div>

                <div className="ext-studio-line">
                  <span className="ext-filter-lbl">展示组件</span>
                  {SHOWCASE_PARTS.map((p) => (
                    <button
                      key={p.id}
                      type="button"
                      className={previewParts.includes(p.id) ? "ext-chip is-on" : "ext-chip"}
                      onClick={() => togglePart(p.id)}
                    >
                      {p.label}
                    </button>
                  ))}
                </div>

                <div className="ext-studio-canvas-wrap">
                  <canvas ref={studioCanvasRef} className="ext-studio-canvas" />
                </div>

                <div className="ext-studio-foot">
                  <span className="s-row-hint">标准 16:9（1280×720），写入扩展目录 preview.png</span>
                  <button
                    type="button"
                    className="s-btn is-primary"
                    disabled={busy}
                    onClick={() => void handleSavePreview(selectedInstalled.id)}
                  >
                    {busy ? "生成中…" : "生成并保存 preview.png"}
                  </button>
                </div>
              </div>
            </Disclosure>
          </CardGroup>
        ) : null}

        <CardGroup title="简介与权限">
          <div className="ext-detail-desc">
            {desc || "独立进程扩展，运行在受控沙箱中，崩溃不影响 Winova 主桌面。"}
          </div>
          {selectedInstalled?.permissions && selectedInstalled.permissions.length > 0 ? (
            <div className="ext-perm-row">
              {selectedInstalled.permissions.map((perm) => (
                <span key={perm} className="ext-chip">
                  {perm}
                </span>
              ))}
            </div>
          ) : null}
        </CardGroup>

        {notice ? <div className="s-note">{notice}</div> : null}
        {error ? <div className="s-note s-error">{error}</div> : null}
      </>
    );
  }

  // ---------------- Main Marketplace / Installed View (Proposal B + Proposal 1 Theme Cards) ----------------
  const themeCount = installed.filter(
    (e) => normalizeCategory(e.category, e.surfaces) === "theme",
  ).length;
  const widgetCount = installed.filter(
    (e) => normalizeCategory(e.category, e.surfaces) === "widget",
  ).length;
  const otherCount = installed.length - themeCount - widgetCount;

  return (
    <>
      <div className="ext-top-header">
        <h1 className="page-title" style={{ margin: 0 }}>
          扩展
        </h1>
        <div className="ext-seg" role="tablist" aria-label="扩展视图">
          <button
            type="button"
            role="tab"
            aria-selected={tab === "market"}
            className={tab === "market" ? "ext-seg-btn is-on" : "ext-seg-btn"}
            onClick={() => setTab("market")}
          >
            扩展市场
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "installed"}
            className={tab === "installed" ? "ext-seg-btn is-on" : "ext-seg-btn"}
            onClick={() => setTab("installed")}
          >
            已安装
          </button>
        </div>
      </div>

      <div className="ext-search-row">
        <label className="ext-search-pill">
          <SearchIcon />
          <input
            type="text"
            placeholder={tab === "market" ? "搜索扩展、主题或桌面小组件…" : "搜索已安装扩展…"}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </label>
        <button
          type="button"
          className={filterOpen || category !== "all" || styleTag !== "all" ? "ext-filter-btn is-on" : "ext-filter-btn"}
          title="筛选分类与风格"
          aria-label="筛选分类与风格"
          onClick={() => setFilterOpen((v) => !v)}
        >
          ≡
        </button>
      </div>

      {filterOpen ? (
        <div className="ext-filter-tray">
          <div className="ext-filter-line">
            <span className="ext-filter-lbl">分类</span>
            {CATEGORIES.map((c) => (
              <button
                key={c.id}
                type="button"
                className={category === c.id ? "ext-chip is-on" : "ext-chip"}
                onClick={() => setCategory(c.id)}
              >
                {c.label}
              </button>
            ))}
          </div>
          <div className="ext-filter-line">
            <span className="ext-filter-lbl">风格</span>
            {STYLE_TAGS.map((t) => (
              <button
                key={t.id}
                type="button"
                className={styleTag === t.id ? "ext-chip is-on" : "ext-chip"}
                onClick={() => setStyleTag(t.id)}
              >
                {t.dot ? <span className="ext-color-dot" style={{ background: t.dot }} /> : null}
                {t.label}
              </button>
            ))}
          </div>
        </div>
      ) : null}

      {!props.extensionsEnabled ? (
        <div className="ext-banner">
          <span>扩展系统当前处于受限关闭状态（零进程占用），开启后运行已安装的扩展。</span>
          <button
            type="button"
            className="s-btn is-primary"
            onClick={() => props.onToggleGlobal(true)}
          >
            启用扩展系统
          </button>
        </div>
      ) : null}

      {notice ? <div className="s-note">{notice}</div> : null}
      {error ? <div className="s-note s-error">{error}</div> : null}

      {tab === "market" ? (
        <>
          {marketThemes.length > 0 ? (
            <section className="ext-shelf">
              <div className="ext-shelf-head">
                <h3 className="ext-shelf-title">美化主题</h3>
                <span className="ext-shelf-sub">16:9 组件实景特写</span>
              </div>
              <div className="ext-theme-grid">
                {marketThemes.map((item) => {
                  const local = installedById.get(item.id);
                  return (
                    <div
                      key={item.id}
                      className="ext-theme-card"
                      onClick={() => {
                        setSelectedFrom("market");
                        setSelectedId(item.id);
                      }}
                    >
                      {local?.previewDataUrl ? (
                        <div className="ext-theme-shot">
                          <img src={local.previewDataUrl} alt={item.name} />
                        </div>
                      ) : (
                        <ThemeMiniShot variant={item.themeVariant ?? "glass"} />
                      )}
                      <div className="ext-theme-foot">
                        <div className="ext-meta">
                          <div className="ext-name">{item.name}</div>
                          <div className="ext-desc">{item.description}</div>
                        </div>
                        <span className="ext-plus-pill">{local ? "已装" : "+ 添加"}</span>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          ) : null}

          {marketFunctional.length > 0 ? (
            <section className="ext-shelf">
              <div className="ext-shelf-head">
                <h3 className="ext-shelf-title">桌面小组件与效率</h3>
                <span className="ext-shelf-sub">点击查看详情与权限</span>
              </div>
              <div className="ext-2col">
                {marketFunctional.map((item) => {
                  const local = installedById.get(item.id);
                  return (
                    <button
                      key={item.id}
                      type="button"
                      className="ext-list-item"
                      onClick={() => {
                        setSelectedFrom("market");
                        setSelectedId(item.id);
                      }}
                    >
                      <span className="ext-glyph">{item.glyph}</span>
                      <span className="ext-meta">
                        <span className="ext-name">{item.name}</span>
                        <span className="ext-desc">{item.description}</span>
                      </span>
                      <span className="ext-plus">{local ? "✓" : "+"}</span>
                    </button>
                  );
                })}
              </div>
            </section>
          ) : null}

          {marketThemes.length === 0 && marketFunctional.length === 0 ? (
            <div className="s-note">没有匹配当前筛选条件的扩展。</div>
          ) : null}
        </>
      ) : (
        <>
          <div className="ext-inst-bar">
            <span className="ext-inst-count">
              已安装扩展 <span className="ext-num-pill">{filteredInstalled.length}</span>
            </span>
            <button
              type="button"
              className="s-btn"
              disabled={busy}
              onClick={() => void handleImport()}
            >
              {busy ? "导入中…" : "+ 导入本地 / ZIP"}
            </button>
          </div>

          {filteredInstalled.length === 0 ? (
            <div className="ext-empty-box">
              <div className="ext-empty-title">还没有已安装的本地扩展</div>
              <div className="ext-empty-sub">
                点击右上角「+ 导入本地 / ZIP」导入扩展包或 `examples/hello-widget/manifest.json`，点进扩展即可开启开发热重载与标准预览图生成。
              </div>
            </div>
          ) : (
            <div className="ext-2col">
              {filteredInstalled.map((ext) => (
                <button
                  key={ext.id}
                  type="button"
                  className="ext-list-item"
                  onClick={() => {
                    setSelectedFrom("installed");
                    setSelectedId(ext.id);
                  }}
                >
                  <span className="ext-glyph">
                    {normalizeCategory(ext.category, ext.surfaces) === "theme" ? "◐" : "◎"}
                  </span>
                  <span className="ext-meta">
                    <span className="ext-name">{ext.name}</span>
                    <span className="ext-desc">
                      {ext.devWatch
                        ? "开发热重载中"
                        : ext.enabled
                          ? ext.description || "已启用"
                          : "已停用"}
                    </span>
                  </span>
                  <span className="ext-more">›</span>
                </button>
              ))}
            </div>
          )}

          <div className="ext-folds">
            <div className="ext-fold-row">
              美化主题 <span className="ext-num-pill">{themeCount}</span>
            </div>
            <div className="ext-fold-row">
              桌面小组件 <span className="ext-num-pill">{widgetCount}</span>
            </div>
            <div className="ext-fold-row">
              效率与开发 <span className="ext-num-pill">{otherCount}</span>
            </div>
          </div>
        </>
      )}
    </>
  );
}

function ThemeMiniShot({ variant, tall }: { variant: "glass" | "matte"; tall?: boolean }) {
  const isGlass = variant === "glass";
  return (
    <div
      className={isGlass ? "ext-theme-shot is-glass" : "ext-theme-shot is-matte"}
      style={tall ? { aspectRatio: "16 / 8.2" } : undefined}
    >
      <div className="ext-shot-bar">
        <span>Winova</span>
        <span className="ext-shot-island" />
        <span>14:42</span>
      </div>
      <div className="ext-shot-widgets">
        <div className="ext-shot-card">
          <span className="ext-shot-cap">时钟 · 北京</span>
          <span className="ext-shot-val">14:42</span>
        </div>
        <div className="ext-shot-card">
          <span className="ext-shot-cap">系统占用</span>
          <span className="ext-shot-ring" />
        </div>
      </div>
      <div className="ext-shot-dock">
        <i />
        <i />
        <i />
        <i />
        <i />
      </div>
    </div>
  );
}
