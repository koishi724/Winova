# Winova 扩展开发快速上手（ABI v1）

Winova 扩展运行在**独立子进程**（Win32 Job Object 隔离，支持内存上限与随主进程自动退出），主进程不 `LoadLibrary` 任何扩展代码、不绑死语言——你可以用 **Python、Node.js、Rust、Go、C#** 等任意语言编写扩展。

> **许可边界**：第三方扩展通过进程边界与 JSON/共享内存通信，**不受 Winova 的 AGPL-3.0 传染约束**，可使用 MIT、Apache-2.0 甚至闭源商业许可（详见 [docs/extensions.md](extensions.md) §5）。

---

## 1. 一分钟运行官方示例扩展

仓库内置零依赖 Python 3 示例：[examples/hello-widget/](../examples/hello-widget/)，一次性演示了首批核心能力：`widget` 桌面小组件、`island` 灵动岛推送、`command` 智能搜索命令、`storage.kv` 持久化存储。

```powershell
# 1. 静态安全评分卡扫描（生成 SHA-256 与权限核查）
winova.exe --ext-scan .\examples\hello-widget

# 2. 开发者实时联调（打印握手、帧尺寸与日志）
winova.exe --ext-dev .\examples\hello-widget 5

# 3. 安装到本机并开启扩展系统（也可在「Winova 设置 → 系统」里打开开关）
winova.exe --ext-install .\examples\hello-widget
winova.exe --ext-enable
```

启用后：
- 桌面会出现 `Hello Winova` 小组件，点击它会在顶部灵动岛弹出问候并持久化计数；
- 按 `Win + S` 输入 `hello` 会直接出现扩展命令「Hello Winova：向灵动岛打招呼」。

---

## 2. `manifest.json` 规范（ABI v1）

```json
{
  "id": "com.yourname.my-ext",
  "name": "我的扩展",
  "version": "0.1.0",
  "abi": 1,
  "min_shell": "0.1.9",
  "entry": "main.py",
  "args": [],
  "surfaces": [
    { "id": "main", "kind": "widget", "size": { "w": 158, "h": 158 }, "interval_ms": 1000 },
    { "id": "island", "kind": "island" },
    { "id": "run", "kind": "command", "command": "demo", "title": "运行示例命令" }
  ],
  "hotkeys": [
    { "id": "toggle", "combo": "Ctrl+Alt+H", "title": "触发扩展动作" }
  ],
  "permissions": ["hotkey", "clipboard.read", "system.info"],
  "resources": { "memory_mb": 128, "cpu_percent": 5 },
  "author": { "name": "YourName", "url": "https://github.com/yourname" },
  "license": "MIT"
}
```

- **支持的表面 `kind`**：`widget`、`panel`、`command`、`island`、`menubar`、`overlay`、`service`（首批已打通 `widget` + `command` + `island` + `hotkey` + `clipboard.*` + `theme.read` + `system.info` + `storage.kv`）。
- **权限枚举**：`fs.read.user`、`fs.write.extdir`（默认授予）、`fs.read.any`、`network`、`spawn`、`clipboard.read`、`clipboard.write`、`clipboard.watch`、`theme.read`（默认授予）、`system.info`、`hotkey`、`context_menu`、`notifications.read`、`shell.open`。

---

## 3. IPC 协议与 Broker 能力（ABI v1）

Winova 启动扩展时注入环境变量：`WINOVA_EXT_PIPE`、`WINOVA_EXT_ID`、`WINOVA_EXT_DATA_DIR`。
管道每帧为 **`4 字节小端 u32 长度` + `UTF-8 JSON`**（上限 1 MiB）。

### 宿主 → 扩展
- `init`：包含 `abi`、`manifest`、`data_dir`、`screen`、`dpi`、`theme`（`"dark"|"light"`）、`accent`（`"#00B8D9"`）、`surfaces[]`（含共享内存名 `shm_name`）。
- `tick`：每秒心跳 `{ "method": "tick", "now_ms": ... }`。
- `input`：点击/滚轮/拖放 `{ "method": "input", "surface": "main", "x": 40.0, "y": 50.0, "button": "left", "kind": "click" }`。
- `command`：`Win + S` 执行扩展命令 `{ "method": "command", "name": "hello", "args": "" }`。
- `hotkey`：由主进程统一注册并分发的全局热键 `{ "method": "hotkey", "id": "toggle" }`。
- `event`：订阅事件推送（`theme.changed`、`clipboard.changed`）。
- `shutdown`：优雅退出通知。

### 扩展 → 宿主 Broker 请求（`method: "request"`）
```json
{ "method": "request", "id": 1, "req": "island.push", "params": { "kind": "toast", "title": "完成", "subtitle": "耗时 1.2s" } }
```
首批已实现 `req`：
- `island.push`（需声明 `island` 表面）：支持 `kind: "toast" | "progress" | "clear"`。
- `storage.kv`：`op: "get" | "set" | "delete" | "list"`，自动持久化在扩展专属目录 `kv.json`。
- `clipboard.read` / `clipboard.write`（需对应权限，`write` 支持 `sensitive: true` 不留历史）。
- `theme.read`（默认可用）：返回当前深浅色与强调色。
- `system.info`（需 `system.info` 权限）：返回电量、电源状态与主题。
- `notify`：发送带扩展来源标签的轻提醒。

---

## 4. 「已认证」Ed25519 签名与验签（维护者工具）

按 [docs/extensions.md](extensions.md) §2 与 §13，「已认证」标记严格绑定 `(id, version, sha256)` 三元组，版本升级自动失效：

```powershell
# 生成维护者 Ed25519 密钥对（私钥仅本地保管，严禁提交到仓库）
winova.exe --ext-keygen .\local-keys

# 对某个版本扩展签发 Ed25519 认证条目（输出可直接写入 index.json）
winova.exe --ext-sign .\examples\hello-widget .\local-keys\winova-ext-signing.key

# 验签（任意改动文件或升版本号均会校验失败）
winova.exe --ext-verify .\examples\hello-widget <signature_base64> .\local-keys\winova-ext-signing.pub
```
