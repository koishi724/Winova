# 📋 Winova 完整交接文档（2027-01-01 00:53，面向零上下文接手模型）

> **给下一个模型：直接读下方「§0 最新现场（2027-01-01）」，自包含，无需任何历史对话。**
> - 范围与取舍契约以根目录 `AGENTS.md` 为准；
> - 构建与操作红线以根目录 `CLAUDE.md` 为准；
> - 实时现场、未提交改动、当前最高优先级 Bug 以本文 **§0** 为准；下文 `§0.0`（2026-12-13）及更早内容仅保留作历史考古。

---

## 0. 最新现场（2027-01-01 00:53，**接手必读**）

### 0.1 当前最高优先级未解 Bug（P0 — 接手第一步）

#### 【P0】最小化窗口动画消失了（用户 2027-01-01 00:53 刚反馈）
- **背景**：上一轮刚修复了「最小化 Antigravity（桌面最后一个非最小化窗口）后，Wallpaper Engine 动态壁纸暂停」的问题（见 §0.2）。**动态壁纸暂停问题已修好**，但用户实测反馈：**现在窗口最小化的动画（Genie 神奇效果 / 最小化过渡动画）没有了**。
- **未做排查，接手后请立刻定位**：
  1. 先核对运行中的 `%APPDATA%\Winova\config.json`（确认 `genie`、`effects` 档位）与系统动画设置 `system::motion_enabled()`（`SPI_GETCLIENTAREAANIMATION`）；
  2. 检查 `apps/dock/src/app.rs` 的最小化动画链路：`on_minimize_start` → `start_flight` / `calm_windows` / `set_window_transitions(hwnd, false)`（注意：`calm_windows` 会把窗口的 `DWMWA_TRANSITIONS_FORCEDISABLED` 设为 `true` 来接管最小化动画；如果 `start_flight` 因某种条件早退、或者 `WinovaFlight` 窗口/WGC 抓图失败，窗口就会变成"零动画瞬隐"！）；
  3. 检查 `apps/dock/src/flight.rs`、`apps/dock/src/app.rs` 里 `EVENT_SYSTEM_MINIMIZESTART` 钩子和 `%LOCALAPPDATA%\Winova\trace.log`（或 `WINOVA_SYNC_DUMP=1`）；
  4. 核对刚改动的 `apps/dock/src/launchpad.rs` 是否产生任何间接影响，或是否原本在近期改动中引入了回退（例如 `display_sized`、`genie_exempt`、`self.fullscreen`、`after_activate` 等条件误拦截了普通窗口的最小化动画）。
- **收尾要求**：修好并实机验证最小化动画恢复且动态壁纸依然不暂停后，将 `apps/dock/src/launchpad.rs` 与最小化动画修复一起 commit、推到 GitHub `main`，并重跑 `python packaging/build-release.py` 同步更新 GitHub Release 安装包。

---

### 0.2 唯一未提交的本地改动（已编译并热替换生效，尚未 commit/push）

- `M apps/dock/src/launchpad.rs`
  - **问题**：关闭后的 `WinovaLaunchpad` 为保持 DComp 表面热启动，停泊在屏外 `(-32000, -32000)`，但之前仍为 `1920×1080` + `WS_EX_TOPMOST` 且**没有 `WS_EX_NOACTIVATE`**。最小化桌面最后一个普通窗口（如 Antigravity）时，Windows 按 Z-order 自动把前台焦点交给停泊态 `WinovaLaunchpad`，导致 Wallpaper Engine 误判为“全屏应用获得焦点”而暂停动态壁纸。
  - **已做修复**：新增 `set_activatable(hwnd, bool)`；创建和 `close()` 停泊时强制加上 `WS_EX_NOACTIVATE` 并降为 `HWND_NOTOPMOST`；`open()` 打开启动台时移除 `WS_EX_NOACTIVATE` 并置顶聚焦。
  - **验证结果**：已编译进当前运行中的 `target/release/winova.exe`（PID `19636`），实机确认停泊态 `WinovaLaunchpad` 为 `top=False, noact=True`，用户已确认「最小化后动态壁纸不动」的 Bug 已修好。

---

### 0.3 Git、GitHub 仓库与 Release 状态

- **工作目录**：`G:\CodeProject\AdvancedUI`（Windows 11，`pwsh`）
- **远程仓库**：`origin = https://github.com/koishi724/Winova.git`
- **当前分支**：`main`（本地完整开发历史备份在本地分支 `local-dev-history`，**不要推到远程**）
- **Git 作者配置**：已改为 `koishi724 <lastelsie@163.com>`（`Cargo.toml` 的 `authors` 同改，不再使用 `Muelle` 作为 Git 贡献者作者；MIT 协议文本保留在 `LICENSE-MUELLE` 与 `docs/THIRD-PARTY.md`）
- **远程最新提交**：
  - `07db463`（`origin/main` & tag `v0.1.9`）：`fix: live Dynamic Island media progress, Fileman maximize sync, and Dock fullscreen handoff`
  - `54176ce`：`Winova 0.1.9: native Rust Windows 11 shell replacement`
- **GitHub Release `v0.1.9`**（id `503622361`，https://github.com/koishi724/Winova/releases/tag/v0.1.9）：
  - 已上传基于 `07db463` 打包的 `Winova-0.1.9-x64-setup.exe`（18.17 MB，SHA-256 `0e136be9ddeda7e9c3b43c877cb8af2e78d8ea6788e1becdc6f1051f3069a35e`）、`SHA256SUMS.txt`、`latest.json`。
- **网络与推送（极其重要，别踩坑）**：
  - 本机 Clash Verge TUN 会中断直连 GitHub TLS，**严禁修改 Clash 配置或规则**（用户明确要求不能动 Clash）。
  - 本机 Watt Toolkit（`Steam++.Accelerator`）以 `System` 模式运行在 **`http://127.0.0.1:26561`**（使用本机受信根证书，无 OCSP/CRL）。
  - 推送 GitHub 固定命令：
    ```powershell
    $env:GCM_INTERACTIVE='never'; $env:GIT_TERMINAL_PROMPT='0'
    git -c http.sslBackend=schannel -c http.schannelCheckRevoke=false -c http.proxy=http://127.0.0.1:26561 -c http.version=HTTP/1.1 push origin main
    ```
  - 上传 Release 附件固定用 `curl.exe --proxy http://127.0.0.1:26561 --ssl-no-revoke --http1.1 -H "Expect:"`（Token 可从 Windows Credential Manager 通过 `"protocol=https`nhost=github.com`n`n" | git credential fill` 获取）。

---

### 0.4 本机实时运行进程 & 操作红线

- **当前运行状态（2027-01-01 00:53）**：
  - `winova.exe`：主 PID `19636` + 守护 `3052` / `24236`（已完全接管，**`explorer.exe` 不驻留**）
  - `winova-bt.exe`：PID `23648`
  - `winova-drop.exe`：PID `24784`
  - `winova-index.exe`：PID `16000`
- **绝对红线（违反会立刻炸现场）**：
  1. **严禁停止、重启或重编正在运行的 `winova-index.exe`**（仅编译 `-p winova` / `-p winova-fileman` 等需要的 crate；`packaging/build-release.py` 不加 `--build` 时直接复用现成 `target/release/winova-index.exe`）。
  2. **严禁拉回 `explorer.exe`** 作为后端。
  3. **热替换纪律**：Windows 锁定运行中的 exe，编新包前先将 `target/release/winova.exe`（或 `winova-fileman.exe`）重命名为 `.prev-<timestamp>`（**不要删旧 `.prev*` 文件**）；停旧进程后必须通过 `Invoke-CimMethod -ClassName Win32_Process -MethodName Create` 脱离启动新进程，并在**单独命令**里确认存活。
  4. **严禁模拟键鼠输入**（禁止 `SetCursorPos` / `SendInput` / `mouse_event` / `keybd_event`）。
  5. **严禁引入常驻 WebView / Electron / .NET 运行时**（主壳体纯 Rust + D2D + DComp；扩展必须跑在独立进程）。
  6. **严禁跑 `cargo fmt --all`**；对用户称呼为 **Nourisher**，简体中文回复，简洁诚实。

---

### 0.5 近期已完成功能与修复总览（2026-12-23 ~ 2026-12-31，勿重复返工）

1. **灵动岛（`apps/dock/src/island.rs`、`media.rs`）**：
   - 纯不透明黑底，AI 工具使用自带白色矢量图标（无字母占位）；
   - 接入 SMTC `GetTimelineProperties()` + `TimelinePropertiesChanged`，音乐展开卡进度条实时推进，媒体按钮去掉圆形底仅保留图标；
   - 音量 HUD 废弃媒体条已清理，音乐控制统一归灵动岛。
2. **寻访（`apps/fileman/`）**：
   - 连体标签栏、路径栏直接输命令开终端、`.lnk` 默认隐藏后缀且展示软件真实图标、重命名自动选后缀前字段 + 完整 `Ctrl+Z`/右键撤销栈、剪切文件降透明度；
   - 绿色最大化按钮重入丢 `WM_SIZE` / `WM_GETMINMAXINFO` 已彻底修复（改为 `PostMessageW(WM_SYSCOMMAND)` + 前置无状态 `WM_NCCALCSIZE`/`WM_GETMINMAXINFO` + 主循环 `sync_size()` 兜底）。
3. **Dock 与全屏游戏兼容（`apps/dock/src/app.rs`、`hud.rs`、`crates/muelle-shell/src/launcher.rs`）**：
   - Dock 激活全屏游戏（如 CS2）前先隐藏灵动岛/退让顶栏与 Dock（加 650ms 交接宽限），改走与系统原生 Alt+Tab 一致的 `AllowSetForegroundWindow` + `SwitchToThisWindow(hwnd, true)`，全屏期间不再由 `after_activate`/`WM_DISPLAYCHANGE` 触发 `refresh()` 或 `SPI_SETWORKAREA`。
4. **独立进程扩展系统（`crates/winova-ext` + `apps/dock/src/ext_runtime.rs` + `examples/hello-widget/`）**：
   - 按 `docs/extensions.md` 实现 ABI v1：7 种 surface、14 种权限、Job Object 隔离、命名管道 JSON-RPC、共享内存 BGRA8 帧、Ed25519 签名校验（`--ext-install/remove/list/scan/log/dev/enable/disable/keygen/sign/verify`）。
5. **天气、桌面与原生外设扩展**：
   - `widgets/weather.rs` 接入 Open-Meteo 零配置实时天气 + 12 套静态噪波云场景；
   - `apps/bt`（`winova-bt.exe`）原生 WinRT 蓝牙 HFP/MAP/PBAP/ANCS 独立扩展进程；`apps/drop`（`winova-drop.exe`）局域网秒传与二维码直弹；`apps/ai`（`winova-ai.exe`）AI 办公助手；
   - `guard.rs` 修复主动右键退出被误拉起；`file_assoc.rs` 修复 `winova_shellhost.dll` 自愈；
   - `apps/installer` 独立可视化单文件安装/卸载程序（可选关闭系统 `WSearch` 索引并备份/还原）；设置页内置双源 GitHub 更新器（国内自动镜像源 + 手动切换）。

### 0.6 已知暂缓/未开工项（用户明确要求先放着）
- 自研护眼/夜间模式及电脑↔手机护眼联动（仅记入 `AGENTS.md` §2.4，暂不开工）；
- 三档接管里的“完全注入档”（暂放着）；
- AI 额度监控补齐更多工具（记在待办中）。

---

# 📋 历史交接档案（2026-12-13 03:30 及更早，仅作考古）

> **以下内容为 2026-12-13 及更早历史记录，与 §0 冲突处一律以 §0 为准。**

---

## 0.0 最新现场（2026-12-13 03:30，**先读这一节**）

**本节覆盖 §0 及后文一切过时结论。冲突时以本节为准。**

### A0. 12-13 凌晨：完全接管已落地 + 两个未解 bug（**最优先读**）

**① 完全接管（P6）已真切，用户 03:0x 点头并已重启**（覆盖下文 A "Winlogon\Shell 从未真切"的旧表述）：
- `HKCU\...\Winlogon\Shell = G:\CodeProject\AdvancedUI\target\release\winova.exe`（HKLM 仍是 `explorer.exe`，有意只改用户级；备份 `shell-original.json` 记 `machine=explorer.exe / user=null`）。
- `HKCU\...\Run`：`Winova` + `WinovaGuard`（`winova.exe --guard-shell`）均已由 `--install-shell` 注册。
- IFEO `explorer.exe\Debugger = G:\CodeProject\AdvancedUI\target\release\winova-fileman.exe`（拦 explorer 启动转寻访），备份 `ifeo-original.json` 原值 `null`。
- **回滚一条命令**：`winova.exe --restore-shell`（同撤 shell / Run / guard / 关联 / IFEO）。
- 重启后现场（03:10 `tasklist`）：**explorer.exe 不在了**；`winova.exe` 11256（主）/1052/6352、`winova-index.exe` 16400、`winova-fileman.exe` 15088/18832/20832；`ShellExperienceHost` 5176、`SearchHost` 13380、`StartMenuExperienceHost` 13456、`ShellHost` 6152、`ShellAppRuntime` 8216、`TextInputHost` 16388 都还在。硬判据：explorer 彻底缺席 = 接管生效。
- `--guard-shell` 安全网**有意保留**：登录 15s 内 dock 没画窗口 → 把 Shell 改回 explorer（但被 IFEO 拦 ⇒ 起 fileman），防黑屏，不是残留。
- **副作用（用户 03:10 报，下一条）**：explorer 不在后，系统截图快捷键失效。

**② 未解 bug：接管后 `Win+Shift+S` 和 `PrintScreen` 截图失效（03:10–03:27，诊断中断，未修）**：
- 用户原话「现在不能截图了」→「Win+Shift+S 和 PrintScreen 不行了」。发生在 P6 重启、explorer 消失之后。
- 已读到的事实：
  - `Win+Shift+S`：本项目**自己接管**这个组合。`hotkeys.rs::win_combo` 里 `VK_S`+shift → `WinCombo::Snipping` → `app.rs::WIN_ACTION` 的 `WIN_SNIPPING` → `launcher::open("ms-screenclip:")`。`PrintScreen` 全仓库 `VK_SNAPSHOT` **零命中**，即完全没处理，explorer 在时靠系统默认路径，现在没人接。
  - `ms-screenclip` 协议在 `HKCR` / `HKLM\SOFTWARE\Classes` / `HKCU\Software\Classes` 三处**都只有 `URL Protocol` + `URL:ms-screenclip`，没有 `shell\open\command`**；系统里也找不到 `SnippingTool.exe`/`ScreenClippingHost.exe`（System32 无）。`ShellExecuteExW` 对这个协议的激活结果**未验证**。
  - `control_center.rs:1632` 也有一处 `launcher::open("ms-screenclip:")`。
  - `AGENTS.md §2.3` 已记载：**本机 UWP 协议激活本身就失败**（`ms-settings:` 在有/无 explorer 都返回 `0x80040900`）。所以 `ms-screenclip:` 很可能是同一类问题，**不一定是接管造成**——接手时先在有 explorer 的对照机器上验证，别直接归罪 P6。
  - 可疑旁证（未定性）：`trace.log` 03:10:34–03:11:33 有约 10 条 `图片 · 1920 × 1080 / 16588988 bytes / source=?`，说明当时剪贴板里确实反复进了全屏位图——PrintScreen 可能"图进了剪贴板但没有 UI/没弹工具"，用户观感=不能用。**别把这条当定论，需复测。**
- **下一步**（未做）：先复现并抓判据——①PrintScreen 后读剪贴板是否有全屏位图（`clip_probe` / `ImageGrab`）；②直接 `ShellExecuteExW("ms-screenclip:")` 看返回码；③确认这台机器的截图工具到底是哪个 exe（AppX 包 `Microsoft.ScreenSketch`，找 `C:\Program Files\WindowsApps\...`）；④决定是修协议激活、直接起截图 exe、还是自己实现截图 UI。**动手前先按 §E 铁律，别再引入新 bug。**

**③ Dock 缩略图压图标一帧（12-12 深夜–12-13 00:36，试了 6 条路，只有 1 条保留，1 条未解）**：
- 根因（确认）：被最小化窗口格子用的是 `DwmRegisterThumbnail` 实时缩略图，由 DWM 合成器压在我们画的内容之上；`DwmUpdateThumbnailProperties` 的目标矩形**下次合成**才生效，DComp 同帧就变 ⇒ 收缩时卡片按旧尺寸压住右边图标一帧，角上小徽标也会露一下。
- **试过并否掉**（按顺序，用户逐条反馈）：①每帧 hide+invalidate → 闪烁（改成只在真移动时隐藏，闪烁好了）；②非悬停用静止几何 → 卡片瞬移（用户否）；③动画期留 2px → 仍压（一帧位移 > 2px）；④动画期藏卡片显示图标 → 卡片消失一下（用户否）；⑤动画期 `DwmFlush()` 对齐合成 → **放大态有时直接没了**，卡死动画循环（撤掉，见下）；⑥动画期隐藏 `Role::Window` 的小徽标 → **保留**，解决"角上露图标"。
- **现状**：`DwmFlush` 已撤，`winova.exe` 00:35:47 重编、pid 23400 → 重启后 11256。只剩"卡片压右边图标一帧"未解。真解是**不用 DWM 缩略图**，改成抓窗口画面当普通图元画进 DComp（`PrintWindow`/`Windows.Graphics.Capture`），结构性改造，没做。
- 顺带：`--quit` 后外壳被 guard 拉起时托盘曾丢给 explorer；P6 接管后 explorer 不在，此路径变化未复测。

### A. 工作树与产物（`git status` 已涨到 43 项，见下）

- HEAD `f885254`（5 提交已落地）。此后**全部未提交**，用户旧令**提交前先问**（多次问过，没答；不要自作主张 commit）。**12-13 03:30 `git status --short` = 43 项（`M` 37 + `??` 6）**；下面是 12-12 02:23 的 40 项清单（多了截图/缩略图相关的几个 `.rs` 改动，未逐项核对）：
  - `M`：`CLAUDE.md`、`Cargo.lock`、`Cargo.toml`、`HANDOFF.md`、`apps/dock/src/{app,backdrop,file_manager,gfx,hotkeys,hud,multi_window_view,scene,search_panel,strings,thumbnails}.rs`、`apps/fileman/Cargo.toml`、`apps/fileman/src/{layout,main,model,quicklook,view}.rs`、`crates/muelle-canvas/src/{d2d,device,lib,path}.rs`、`crates/muelle-shell/Cargo.toml`、`crates/muelle-shell/src/{file_actions,index_client,launcher,lib,open,system,tracker}.rs`、`crates/muelle-ui/src/theme.rs`
  - `??`：`apps/fileman/src/{archive,frost}.rs`、`crates/muelle-shell/src/clipboard.rs`、`crates/muelle-shell/tests/`、`docs/design/clipboard-panel-v1.html`、`steam_appid.txt`
- release 产物 mtime（12-12 02:23）：`winova.exe` **12-12 02:08:25**（设备丢失自愈版）、`winova-fileman.exe` **12-10 06:10:38**、`winova-index.exe` 旧。外壳当前主 pid **12112** / `--guard` 10720 / `--guard-shell` 8892。**换号后 PID 必变，先 `tasklist` 核对；没进程就从 `target/release/winova.exe` 起。**
- 测试基线：`cargo test -p winova` **118 passed**（8 ignored，含 Win 卡键新增 2 个）；`-p muelle-canvas` **6 passed**；`-p winova-fileman` **13 passed**；`-p muelle-shell` **130 passed**。其余 crate 基线（12-05 早）：core 65 / files-view 15 / ui 28 / index 70。
- ~~并存模式不变 / `Winlogon\Shell` 从未真切~~ **已过时，见 §A0①：12-13 已完全接管，explorer 不驻留**。注册表三处关联/IFEO 是 12-02 P5 留下的，备份 `ifeo-original.json`；恢复用 `winova.exe --restore-shell`（或 `--restore-ifeo` 只撤 IFEO）。
- **别碰 P3（壁纸层）、别 commit、别杀 `ShellExperienceHost`、别 taskkill Wallpaper Engine。** release `winova.exe` **12-13 07:47:24**（8.6MB，含 §B⑫ 系统菜单 + 品牌图标、§B⑬ 托盘/毛玻璃、§B⑭ 浮层收尾；主 pid **27588**）；`winova-fileman.exe` 12-12 23:52:58；`winova-index.exe` 12-05 04:08:04。

### B. 本轮（12-06）完成的东西

**① 寻访打不开某些 exe**（`crates/muelle-shell/src/open.rs`）：`CreateProcessW` 对 `requireAdministrator` 返 **740** 且不弹 UAC → 捕获后走 `ShellExecuteExW(verb="runas")`，`SEE_MASK_NOASYNC|SEE_MASK_NOCLOSEPROCESS`，**故意不设 `SEE_MASK_FLAG_NO_UI`**。另修 `%*` 被当第二个文件占位符（exe 被启动成 `"a.exe" "a.exe"`）→ `%2..%9`/`%*` 展开为空。判据：修前 `regedt32/diskpart/mmc` 全 740；修后 `consent.exe` 出现、用户同意后 `abierto: … (pid 14968)`；双击 cmd 副本只起 **1** 个进程。`consent.exe` 是 SYSTEM，**杀不掉，只能等人点**。

**② 分栏视图重构**（`apps/fileman/src/{main,model,view}.rs`）：用户 12:12 拍板 **"派生 + 只读可见层、不加缓存"**。新增 `App.levels_for: Option<(PathBuf,f32)>`；`prepare()` 判目录/宽度变了才 `rebuild_levels()`；用 `parent()` 走祖先链、只 `read_folder()` 最后 `parents` 层；`ColumnView` 删 `path`；`focus` 只给最后一列；columns 的 push/pop 全删；`paint_columns` 删 `skip`；`up()` 爬出后选中刚离开的文件夹。消掉五个根因：Tab 残留 / navigate 无条件压栈 / `KEEP=12` 砍链 / 父列快照不刷新 / skip 索引错位。顺带修 `hit_at`：`point.0 < CONTENT_X` 挡在 `nav_button` 前 → 返回/前进箭头（x16..78）永远点不到，加 `&& point.1 >= BODY`。判据（PID 18776，`WINOVA_FM_DUMP=1` 探针已删）：点下载 → `C:\#33@- | C:\Users#10@- | …\Administrator#143@Downloads`（旧列一条不剩）；tab 切换全链复原；860×760 → `parents=2` 只留 L2/L3。截图 `cv-final1/2.png`、`cv-r2.png`。

**③ 三张截图对应的视觉修复**（`apps/fileman/src/{layout,view}.rs`）：
- 卡片左上圆角那根竖线：发丝线原来从 `BODY` 起画，圆角 12px 那段立在玻璃里 → 新常量 `CARD_RADIUS=12.0`，从 `BODY + CARD_RADIUS` 起画到窗口底。
- 三段视图图标不居中：30×24 的 cell，图标从 `+8/+6` 改 `+7/+4`。实测胶囊 cx1365 / 图标 cx1365，cy67 / cy67。
- 底部路径栏：原 `card_rect` 只探进栏 12px，下面 20px 透出**桌面壁纸**，像内容被硬切。`card_rect` 到窗口底；新增 `Layout::paint_rect()`（viewport 向下延伸，**只给绘制**，`list_rect` 仍是命中/滚动钳制）；`paint_columns` 的 `bottom` 改 `layout.height`；`paint_status` 先铺 `palette.surface_translucent` 再画线/文字。**不是真高斯模糊**（D2D 单 context，要离屏 target + blur）；透出来的文字带影子但不糊。截图 `G:/Coding/tmp/fm-a.png`、`fm-corner.png`、`fm-bar.png`。

**④ dock 放大收起被裁**（`apps/dock/src/app.rs`）：`place_windows` 的 `open = hovering || drag` 在指针离开当帧就把 `SetWindowRgn` 收到 `bar.top`，而 magnifier 还要 ~200ms 才收回 → 头顶被窗口区域裁掉。改 `open` 再加 `!self.amount.is_settled()`；`tick` 里 `was_magnified = !amount.is_settled()`（step 前取），翻转帧补 `place_windows()`，否则区域永远开着吞点击。`region.log` 现在要 `WINOVA_REGION_DUMP=1` 才写。

**⑤ 音量键复活 + 全屏不抢窗口**（`apps/dock/src/{app,hotkeys,hud}.rs`、`crates/muelle-shell/src/tracker.rs`）：
- **根因**：键盘发的是普通 `0x71/0x72`（F2/F3），**不是** `VK_VOLUME_*`；真正的音量语义走 `WM_APPCOMMAND` → 系统广播 `HSHELL_APPCOMMAND` 给注册了 shell hook 的窗口。以前接的是 explorer（被 IFEO 拦掉后没人接），Winova 注册了 hook 却没处理 `code=12`。
- **修**：`app.rs` 加 `HSHELL_APPCOMMAND=12`（`lParam>>16`：8 静音 / 9 减 / 10 加）→ `apply_volume_key`（STEP=0.02，加音量先解除静音，写完回读 trace）；`WM_APPCOMMAND` 同款兜底（非音量命令回 `DefWindowProcW`）；钩子里 `VK_VOLUME_UP/DOWN/MUTE → WM_APP_VOLUME_KEY` 冗余路径。
- **判据（用户 14:17–14:18 真机实测）**：`trace.log` `shellhook: appcommand=10` ×7 / `=9` ×8 → `volume: Up -> 0.92…1.00`、`Down -> 0.98…0.84`，**一次按键一次写入（无双触发）**，主音量 1.00 → 0.86。用户 14:23 确认"好像没问题了"、14:23:47 确认**全屏也没问题**。
- **全屏**：`hud::show()` 首行 `fullscreen_app()` = `SHQueryUserNotificationState`（BUSY/D3D_FULL_SCREEN/PRESENTATION）+ 几何兜底 `tracker::foreground_covers(主屏)`（前台非本进程、非最小化、盖满屏幕），与 dock 自己让位全屏同一判据。全屏只改数值、**卡片不弹**，DWM 不会把游戏踢回桌面。用户问"不弹 HUD 算不算 bug"→ 答：不算，与 Windows 自身 OSD 一致；独占全屏下"弹 HUD"和"不抢窗口"互斥。

**⑥ Dock 圆点/图标不刷新（2026-12-06 15:27–15:56，已修并实测）**：症状 = 应用关了圆点不消失、应用开了图标不进应用区。
- **根因两层**，都在 `apps/dock/src/app.rs`：
  1. `on_win_event` 的 CREATE/SHOW/HIDE/DESTROY 分支直接 `with_app(... request_sync)`；而图标提取（shell COM）会**泵消息**，事件恰好在 `APP` 已被借用时送达 → `el dock estaba ocupado; se ignora`（启动一次就丢 15 条），列表停在上一次同步。
  2. WPF/WinUI 窗口**创建时没有标题**，`tracker::is_app_window` 要求有标题 ⇒ CREATE/SHOW 两条都被判"不是应用窗口"，之后没人再说它变成了应用窗口（`EVENT_OBJECT_NAMECHANGE` 没挂） ⇒ PCL（WPF）、记事本（WinUI）永远进不了列表。
- **修**：①新增 `SYNC_PENDING: AtomicBool` + `request_sync_now()`，借不到就挂起，`message_loop` 每轮开头补做（事件永不丢）；②新挂 `EVENT_OBJECT_NAMECHANGE`（`NAME_HOOK`），仅对**不在列表里的窗口**触发重读（已列出的重命名是终端/浏览器的噪音，照旧忽略）；③4 个钩子装完写一行 `events.log`（`SetWinEventHook` 失败是静默的，值为 0 即失败）；④`WINOVA_SYNC_DUMP=1` 时每次列表变化写 `sync.log`。
- **判据**：10 轮 `charmap.exe` 开关，`sync.log` 每轮 `leidas` 8→9→8（10/10）；`charmap` 图标开即出现在应用区并带点、关即退回最近区；`PCL` 同样带点；`stderr` 不再出现 `ocupado`；`cargo test -p winova` **116 passed**。产物 `winova.exe` 15:53，主 pid 26064 + 守护 408 / 5736。

**⑥b 圆点不消失的真凶：窗口列表被抢先刷新，robe 的同步被"没变化"挡掉（2026-12-10 20:20–20:55，已修并实测）**：用户报"记事本关了圆点还在，不论哪个应用"。⑥ 那两层修完仍在，因为还有第三条路。
- **根因（`apps/dock/src/app.rs::on_foreground_changed`）**：打开/关闭应用时**前台必然同时切换** ⇒ 这个函数先跑，`self.windows = fold_fileman(self.tracker.list())` 直接把新读到的列表写进去，**却不碰 roster**；40ms 后 `SYNC_TIMER` 到点的 `sync()` 再读一次，`fresh == self.windows` 成立 → 走 `if unchanged && self.started { return }` **在 `roster.sync` 之前返回**。于是"读到的列表"和"画出来的圆点"永久分家：关掉的留着点、新开的没有点，直到某个无关变化强行走完整趟。**判据（复现）**：`WINOVA_SYNC_DUMP=1` 下开记事本，`sync.log` 反复 `sync: 3 ventanas` 却没有任何 `sync: ventanas=3 -> [...]`，`trace.log` 也没有 `dock: correr=` 新增 —— 列表对、roster 落后。修前同一个动作两次都没加上，修后 0.3s 内加上。
- **修（三处，各自独立成立）**：①`on_foreground_changed` 刷完列表立刻 `self.reconcile_roster()?`，让 roster 和场景跟着这次读走；②`sync()` 的早退条件从 `unchanged` 改成 `unchanged && !self.roster_disagrees()`（新增 `roster_disagrees()`：roster 里的 running 位必须和 `self.windows` 一致）；③`reconcile`（1.5s）新增两个判据——`diverged`（同上，发现不一致就 `reconcile_roster()` 就地修，不重走 EnumWindows）+ `recycled`（句柄被系统回收给了别的进程：`IsWindow`/可见位都说 true，只有 pid 能识破）；并新增 `reconcile_roster()` 只同步 roster + 场景，不走桌面层。
- **顺手堵的两个洞**：`tracker.app_ids` 缓存改为 `HashMap<isize,(pid,String)>`，命中还要 pid 相同（**句柄不是身份**，否则新窗口继承死应用的名字：关掉的留点、真身丢点）；`TrackedWindow` 加 `pid` 字段（回收句柄会破坏相等性，从而逼出重读）。`message_loop` 的 `SYNC_PENDING` 只在请求**真的被接住**时才清，不再二次拒绝后永久丢失。
- **判据（本机实测，pid 22140）**：开记事本 → `20:53:56.264 correr=[…, Notepad]`（0.3s）；关 → `20:53:53.191` 掉出（0.19s）；`taskkill /F` 硬杀 → 4s 内掉出（reconcile 兜底）；设置（`ApplicationFrameWindow`，关闭是 cloaked 而非销毁）关掉 3s 内掉出。截图对：`G:/Coding/tmp/s_onb.png`（运行区带点）/`s_offb.png`（退回最近区、无点）。`cargo test -p winova` **116 passed**、`-p muelle-shell` **130 passed**。
- **新增常开日志**：`trace.log` 里 `dock: correr=[…]`，只在运行集合**变化时**写一行（守护重启时 stderr 无处可去，这是唯一留得下的证据）。

**⑦ 寻访多窗口 + 标签拖出成新窗（2026-12-06 16:19–16:30，已修并实测）**：用户报「寻访每次好像只能打开一个窗口」，并要求「把左上角标签页拖出来变成新窗口」。`apps/fileman/src/main.rs`。
- **多窗口**：`activate_existing()` 原来对所有启动都做交接（"一个窗口"是当时的模型）。改成 **只有 `--select`/`/select,` 这类「打开文件位置」才交给已开窗口**（它要的是高亮，不是第二个窗口），其余启动（Dock 磁贴、双击文件夹、`start .`）各开各的窗口。新窗口按 Explorer 方式层叠（`window_origin()`：120,80 起、每层 +28,+28、贴到工作区边界就回到左上角 60,60）。
- **标签拖出**：`TabDrag{index,start,out}` + 阈值 `TAB_DETACH=24`（比文件拖拽的 `DRAG_START=4` 大，点标签时手抖仍算点击）。按下标签只**上膛**（`switch_tab` + `SetCapture`）；移动超阈值 → `out=true`，`Scene.dragging` 让该标签从条上消失（"在手里"）；松手 → `detach_tab()`：以 `winova-fileman.exe <文件夹> --at <屏幕x,屏幕y>` 起新进程，然后 `close_tab(index)`（唯一标签时连窗口一起关，不留空洞）。
- **判据**：3 窗口层叠 120,80 / 148,108 / 176,136；`--at 198,320` 精确落在指针处（`GetWindowRect` 与 `starts.log` argv 双向核对）；3 标签拖走一个后剩 2 个、新窗口只有 1 个且是同一文件夹；单标签拖出后旧窗口消失、新窗口在落点；`--select <文件>` 0.06s 退出且不新增窗口（交接路径未被破坏）；`cargo test -p winova-fileman` **11 passed**（新增 2 个 `--at` 解析用例）。产物 `winova-fileman.exe` 16:29。
- **注意**：`--at` 在 `startup_target()` 里被摘掉后才进 `classify()`，否则它会被当成要打开的文件夹。

**⑧ 寻访替换确认（2026-12-06 16:30–16:52，已做并实测）**：用户问「寻访有没有文件替换的提示框」——**原来没有**，粘贴到同名文件是**静默覆盖**（`transfer()` 用 `FOF_NOCONFIRMATION|FOF_SILENT|FOF_NOERRORUI`，SHFileOperation 直接以"全是"回答）。
- **泛化确认框**：`confirm: bool`（只会说"删除/移到回收站"）→ `ask: Option<Ask>{title, body, buttons: Vec<AskButton{label, answer, tone}>}`，`Answer = Cancel|Delete|Replace|Skip`。绘制 `view::paint_ask` + `AskScene{title, body, buttons, hover}`，`AskTone = Plain|Accent|Danger`；命中 `Hover::Ask(slot)`（替掉 `ConfirmCancel/ConfirmDelete`）。几何 `layout::ask_panel()`（420×152，居中）+ `ask_button(slot, count)`（104×30，gap 10，右对齐，从右往左挤）。点击/Enter/Esc 全走 `answer(slot)` → `act(Answer)`，三处不会各说各话。
- **粘贴路径**：`paste()`/`drop_in()` 都改走 `begin_transfer(paths, cut)`：先剔掉"目标是源所在文件夹"的项（拖到自己身上不是提问），再算 `taken_at(dir, source)` 冲突集；无冲突直接 `run_transfer`，有冲突挂 `pending` 并弹「替换文件」三按钮（取消/跳过/**替换**）。`run_transfer(paths, cut, replace)`：`replace=false` 只滤掉冲突项照抄其余，`true` 全发。`Pending` 单独存而不是读剪贴板——对话框开着时用户可能在别处 Ctrl+C。
- **顺带修正**：回收站里的删除对话框原来说"移到回收站"（那里其实是永久删除），现按 `is_bin()` 改文案；多选时显示数量。
- **判据**：替换 → 目标 `BBB`→`AAA`；跳过（混合场景：源 `a-sub/`+`z.txt`，目标已有 `z.txt`）→ `a-sub` 被复制、`z.txt` 保持 `BBB`；取消 → 什么都没复制；无冲突 → 静默复制不弹框；剪切+替换 → 源消失、目标 `AAA`；`Esc` 取消（保持 `BBB`）、`Enter` 按默认=替换（变 `AAA`）；删除对话框两个按钮配色不变（`del_dialog` 截图）；`cargo test -p winova-fileman` **13 passed**（新增冲突判定与提示名 2 个用例）。产物 `winova-fileman.exe` 16:44。
- **新调试口**：`WINOVA_MENU_DUMP=1` → `%LOCALAPPDATA%\Winova\menu.log` 写每次菜单的 `at=(x,y)` 和每行 `[标签|绝对y+高]`。**点菜单别再靠数行或看图像素**（图像会被缩放，`row_at` 只认窗口坐标）；探针读这行直接点。旧版靠"Down×N 然后 Enter"数错了会点到「新建文本文档」。
- **已知未做**：粘贴**文件夹**时，文件夹名不冲突但里面的同名文件仍会被静默合并覆盖（冲突只在顶层逐个源判一次）；要逐项确认得走 IFileOperation + `IFileOperationProgressSink` 的 `PostCopyItem`。

**⑨ 寻访三处：复制粘贴跨窗口、拖动语义可见、搜索范围（2026-12-06 17:27–18:00，已修并实测）**
- **① Ctrl+C/V 其实不是键的问题**：`copy()` 只把路径塞进 `self.clipboard`（进程内字段），从没写过系统剪贴板 ⇒ 另一个窗口按 Ctrl+V 必然读到空。`GetKeyState` 那条路本来是对的。
  - 新增 `file_actions::clipboard_put_files(&[PathBuf], cut)`：`CF_HDROP`（DROPFILES + 双 NUL UTF-16）+ `Preferred DropEffect`（MOVE/COPY），失败不破坏旧内容；`has_clipboard_files()` 供菜单「粘贴」置灰用；`clipboard_files_are_cut()` 读回是否剪切。`self.clipboard` 字段**已删除**。
  - 判据（两个独立进程，剪贴板是唯一纽带）：A 窗口菜单「复制」→ 系统剪贴板读出 `scope2\alpha.txt`；B 窗口「粘贴」→ `other\alpha.txt` 内容 `AAA`、源仍在；「剪切」→ 源消失。
- **② 拖动的移动/复制要看得见**：`DragOver` 原来忽略指针与按键、只回 `COPY|MOVE`，用户只能猜。现在 `drop_hint` + `view::paint_drop_hint` 在指针旁画胶囊：**「→ 移动到 『x』」/「＋ 复制到 『x』」**（accent 色的 ＋ 表示复制）。规则同落盘：Ctrl 复制、Alt 移动、都不按则同卷移动/跨卷复制。顺带修：**拖到文件夹行以前也是丢进当前文件夹**，现在 `drop_folder()` 按指针下的行取目标，`begin_transfer_to(paths, cut, folder)` / `run_transfer(..., folder)` 全程带目的地。
  - 判据：`WINOVA_FILEMAN_STATE=drophint` / `drophint,copy` 两种截图（`drop_move.png` / `drop_copy.png`）。**真实 OLE 拖动无法用 PostMessage 造**，落点归行只做了代码审查。
- **③ 搜索越界**：`refilter()` 原逻辑是"本文件夹没匹配就直接拿全盘索引结果顶上"，界面无任何提示 —— 这就是"选着 A 文件夹却列出别处文件"。
  - 语义按用户定：**范围 = 当前这一层往下全部**（选盘根就是整盘，选文件夹就是该子树）。本地同名过滤立即出，深层结果由 `search_worker`（`WM_APP_SEARCH` + `search_seq` 丢弃过期回答）查索引并按路径前缀过滤后合并；`search_under()` 里 `needs_separator = !under.ends_with('\\')`，**否则 `G:\` 会把整盘结果全滤掉**。
  - **顺带修索引客户端**：`index_client` 的管道是 `FILE_SHARE_NONE` 单实例，别的窗口/外壳面板占用时 `ask()` 直接返回空 ⇒ 与"没有匹配"无法区分。现在 `ask()` 重试 4 次、每次 `WaitNamedPipeW(80ms)`；判据：盘根查询连跑 3/3 命中（修前约一半落空）。为此 `muelle-shell/Cargo.toml` 加了 `Win32_System_Pipes`。
  - 判据（`search.log`，7/7 PASS）：子文件夹不许出现兄弟目录同名文件（n=0）；子目录文件搜得到；本层文件搜得到；上一层搜得到其子树；**盘根搜得到整盘**；兄弟目录跨界为 0；乱码查询为空。
- **新调试口**：`WINOVA_MENU_DUMP=1`（菜单 `at` 与每行绝对 y，见 ⑧）、`WINOVA_SEARCH_DUMP=1`（每次 refilter/合并后的 `q=… scope=… n=… [路径…]`）、`WINOVA_FILEMAN_STATE` 新增 `query=<文本>` 与 `drophint[,copy]`。
- 产物 `winova-fileman.exe` 18:00；`cargo test -p winova-fileman` **13 passed**。

**⑤ Dock 圆点：关不掉 / 新开的不亮（12-06 21:00 与 21:26 两次报障，同一条线）**

**21:00 报「i-menu 关了圆点还在」**：不是 running 判定错，是 `sync()` 里 `roster.sync()` 先把状态改掉、`rebuild_dock()?` 一失败整轮作废 —— delta 检测（roster/minimized 变没变）下一轮已经是 false，于是**永远不再重建**，画面停在上一帧。已改：`apply_dock()` 包住 `rebuild_dock()`，失败只记日志、不再中断整轮。

**21:26 报「新开的东西没圆点、图标还弹跳几秒」**：**是我自己搞的**。为了造「事件丢失」，我对运行中的外壳调了跨进程 `UnhookWinEvent`，它返回 FALSE 却照样把外壳的 `ventana` 钩子断了 —— 之后新建窗口一律没人报，roster 不知道，弹跳只能等满时长。**教训：别对外壳的钩子做跨进程操作，`UnhookWinEvent` 会「失败成功」。** 重启外壳即恢复。

**排障中发现真问题：窗口事件不可靠**。同一份二进制，一次启动能收到 `EVENT_OBJECT_CREATE/DESTROY`（`WINOVA_SYNC_DUMP=1` 能看到 `evento 32768`），另一次一条都不来，而钩子句柄都非零。所以**不能只靠事件**。已加**窗口数量普查兜底**：`crates/muelle-shell/src/tracker.rs::app_window_census()` + `RECONCILE_TIMER`（1.5s）—— 走一遍顶层窗口，用与 `is_app_window` 完全相同的 style/owner/pid 判定（**唯一省掉的就是查标题那次跨进程调用**），计数变了就重读。进和出都兜得住；`is_app_window` 已拆成 `is_app_window_cheap() + has_title()`，两处判定不会漂。静置 30s CPU **0.28%**（基线 0.23%）。

- 判据（全部在 21:41 版上）：**寻访** 关掉 → 圆点消失；再启动 → 2.5s 内回来；再关 → 消失（`G:/Coding/tmp/f1_none.png`、`f2_open.png`、`f3_closed.png`）；`cargo test -p winova` **116 passed**、`-p muelle-shell` **130 passed**；无 `perf.log`（无超过 8ms 的操作）。
- 调试口 `WINOVA_SYNC_DUMP=1` 会写 `sync.log`：`sync: inicio` / `sync: N ventanas` / `sync: ventanas=N -> […]` / `reconcile: aparece=… gone=… pintado=…` / `sync: fin entradas=… running=[…]`。**判断圆点对不对先看 `running=`，再看 `entradas=`。**
- 换运行中外壳 exe 的手法：`mv winova.exe winova.prev.exe` → `cargo build --release -p winova` → `winova.exe --quit`（守护自动拉起新 exe）。Windows 允许改名、不允许覆盖运行中的映像。
- **下一个嫌疑**（没动）：`tracker.app_ids` 以 hwnd 为键，句柄被复用时 `list()` 先命中旧缓存再剪枝，会把新窗口记成旧 app（圆点跑到错的图标上）。要修就给缓存加 pid 比对。
- **另**：`charmap.exe` 在部分进程里**始终进不了窗口列表**（大概率是 `has_title` 的 `SendMessageTimeoutW` 拿不到标题），验证这类逻辑用 `winova-fileman.exe` 才可靠。

**⑦ Dock 底板变灰（12-07 两轮，已彻底改成「自己拍照」）**

**症状**：底板是一块均匀浅灰板，看不出壁纸颜色。用户原话「dock栏又变灰了」。

**根因一（结构）**：Dock 有两个窗口——画图的大窗 `visual` 和**只为接鼠标**的 `input`（1447×288，正好压在 bar 上，里面只有一个空 root）。玻璃原本靠 `CreateHostBackdropBrush`，它采「窗口背后」，于是采到了自己的空 `input`；DWM 对「什么都没画的表面」回一个平表面 → 灰板。判据：`ShowWindow(input, SW_HIDE)` 后同像素从 `(207,204,201)` 变 `(66,70,67)`（=壁纸色），恢复后复原。给 `input` 设 `DWMWA_USE_HOSTBACKDROPBRUSH`/`DWMWA_SYSTEMBACKDROP_TYPE` 都返回 `Ok` 但像素不变；把它提到 `visual` 之上也无变化。**`tracker`/`app` 里没敢动鼠标命中**（动 `input` 会砸 hover/点击），所以放弃修 DWM，改用自己拍照。

**根因二（更阴，第一版改完仍然灰）**：启动时拍的那张照片是**黑的**。`wait_for_backdrop` 探的是屏幕**中心**，那里已经亮（`max=243`），但 bar 所在的**最底部条带**还在黑着——`plate_grab mean=48`，裁出来 `mean=0`，于是底板 = tint over black = `(110,110,111)`，和当年 layered 的灰一模一样。**判据链**：`glass.log` 里 `plate_crop: 1149x69 mean=0`。

**改法**
- `backdrop::grab()`：只 BitBlt、不模糊、全分辨率（`capture()` 改为 `grab()` + `blur()` 两步，模糊仍是 `pub(crate)`）。
- 启动：`shot_desktop()` 原地重试（判据是**要拍的那块矩形**亮不亮，不是屏幕中心；`PLATE_TRIES=25`、`PLATE_STEP_MS=80`，上限 2 秒），拍到了才继续。
- 每次重建 Dock：按 bar 的屏幕矩形从照片里裁，**先裁后糊**（先糊后裁会把 bar 上方那条亮边拖进整块底板，底板变近白——踩过），做成 `CompositionSurfaceBrush`，用 `scene::Backdrop::Shot` 当材质。HUD/控制中心/多窗口预览仍走 `Backdrop::Host`。
- 重拍：`WM_SETTINGCHANGE` 带 `SPI_SETDESKWALLPAPER(0x14)` → `PLATE_TIMER`（一次性，250ms）→ `recapture_plate()`：两个窗口 `SWP_HIDEWINDOW` → **`DwmFlush()`**（不 flush 的话屏幕拷贝还是旧帧，拍到的是底板自己）→ `grab` → 显示回来 → 若仍黑就再排一次（`plate_tries` 上限 25）。睡眠唤醒（`PBT_APMRESUMEAUTOMATIC`）也重拍。
- `PLATE_TIMER=17`（**16 已被 `RECONCILE_TIMER` 占用**，撞过，导致壁纸分支排的定时器被 reconcile 分支吃掉、怎么点都不生效）。

**判据（20:59 版）**
- 启动：`glass.log` 出现 `plate_grab: try=0 mean=196`（旧版是 `mean=48` → crop `mean=0`）；
- 壁纸变更端到端：`SystemParametersInfo(SPI_SETDESKWALLPAPER, 同一张图, SPIF_SENDCHANGE)` → 日志 `settingchange: wallpaper` → `recapture: bar=(386,1003,1149x69)` → `plate_shot: … mean=219`；把白色窗口垫到 Dock 后面后重拍，`mean` 从 240 变 219，即照片跟着桌面走；
- 底板像素随位置变化（同一条线上 `(229,236,229)…(250,250,251)`），不再是恒定值；
- `cargo test -p winova` **116 passed**；截图 `G:/Coding/tmp/g12_final.png`。

**已知边界（必须说清，别当 bug 再报）**：这张照片在**启动 / 换壁纸 / 唤醒**时更新。窗口在 Dock 后面移动不会让它实时变（实时就得每帧把 Dock 藏起来拍照，会闪）。macOS 那边确实是实时的；要做就得上"桌面宿主自己的离屏表面"这条路，代价是另一摊活。另外底板亮不亮取决于**bar 正下方那条带**：现在是 Windows 默认壁纸的白边，所以看着偏白；换成深色壁纸就是深色玻璃，不是「灰板」。

**别再走的路**：① `WS_EX_LAYERED`（backdrop 直接全黑，已回滚两次）；② 给 `input` 加 backdrop 属性（无效）；③ 把 `input` 提到 `visual` 之上（无效）；④ 从 `Progman`/`WorkerW` 的 DC 抓壁纸（全黑，WPE 是 D3D 画的不进 GDI）。

**⑨ 点 Dock 图标 / 超级搜索点开软件打不开（2026-12-11 21:14–21:35，已修并实测）**：用户报「点图标只有鼠标指针转一下，没有任何窗口；OBS 报 `Failed to find locale/en-US.ini`；只有寻访里双击能打开」。
- **根因（`crates/muelle-shell/src/launcher.rs::shell_execute`）**：走的是 `ShellExecuteExW(open, lpFile=exe)`，**没给 `lpDirectory`** ⇒ 子进程继承**调用者**的当前目录，也就是 dock/`--shell-worker` 的启动目录（本机 `G:\CodeProject\AdvancedUI`）。任何按相对路径读自己资源的程序都会当场死或弹错框。**寻访能开**是因为它走的是另一条路（`open::open` → `run()` → `CreateProcessW`，`lpDirectory` = exe 所在目录），所以只有一条路是好的。
- **判据（可复现的对照）**：`cwd=G:\CodeProject\AdvancedUI` 下 `ShellExecuteExW` 起 `D:\Program Files\obs-studio\bin\64bit\obs64.exe` → 立刻弹 `Error / Failed to find locale/en-US.ini`（与用户截图逐字一致）；同一个调用把 `lpDirectory` 设成 exe 目录 → 无此框、正常进主界面（`OBS 33.0.1 - 配置文件: PC`）。修后在 Dock 上点 OBS 磁贴：`trace.log` `--shell-worker` → `dock: correr=[…, obs64.exe]`，主窗口正常。
- **修**：新增 `executable_folder(id)`（只对**真实存在的 `.exe`** 返回父目录；`.lnk`/`.url` 自带工作目录、`shell:AppsFolder\…` 不是文件，都返回 `None`），`shell_execute` 把它塞进 `lpDirectory`。`open_as_admin`/`open_with` 同函数，一并修好。
- **注意**：这**只**修「程序自己有资源要读」这一类；`Upscayl` 打不开是它自己的问题（`%APPDATA%\Upscayl\logs\main.log` 末行 `vkCreateInstance failed -9`，GPU 掉成 SwiftShader；`CreateProcessW` + 正确 cwd 直接起也 1 秒内 rc=0 退出，与 dock 无关）。别把应用自己的启动失败记到 shell 头上。

**⑩ Win 键卡住 + RegisterHotKey 全被占用（12-11 20:08–20:17，已修并实测）**：用户报「键盘 Win 键像卡住一样」。
- **两层同源**：①trace 里两次 `abajo` 只对应一次 `arriba`，被吞的抬起让系统永久认为 Win down（铁证：杀光 winova 后 `GetAsyncKeyState(VK_LWIN)` 仍 down）；②此时 `RegisterHotKey(MOD_WIN, V/S/D/E)` 全返 1409（系统认为 Win 按着），单按 `E` 等于 Win+E → `WM_HOTKEY` → 开文件管理器，**这条路径不经过钩子**。
- **修**：`hotkeys.rs` 抬起只在「对应按下也被我们吞了」时才吞，否则放行（回到「永远不要吞 up」）；`install()` 主动发一次 `keybd_event` 清幽灵键；`app.rs` 的 `WM_HOTKEY` 在钩子在位时一律忽略（`hotkeys::hook_active()`），只认钩子派发。Alt+V 不受影响。
- **判据**：`modwatch.py` 采样 20:13:32 `down=LWIN` → **20:15:22 `down=-`**（用户按一下 Win 放掉）；`cargo test -p winova` **118 passed**（新增 2 个测试）。**遗留**：最初「按下被吞、抬起没被吞」的触发条件未定，怀疑 UI 线程卡顿导致系统悄悄摘钩子；再复现先开 `WINOVA_KEY_DUMP=1` 抓完整序列。

**⑪ GPU 设备丢失 → 自愈重启（12-12 01:33–02:08，已修并端到端验证）**：用户显卡驱动更新（32.0.16.2147）后屏幕只剩灰条。
- **根因**：设备拆除重建后 D3D/D2D 进入 removed 状态；全仓库 `DEVICE_REMOVED`/`D2DERR_RECREATE_TARGET` 零命中，`rebuild_dock()` 每帧拿死设备建 stage 必败 → 静默只写 `plate: sin escena donde poner el cristal`（60ms 一条），永不恢复。用户判断「这是设计缺陷」正确。
- **修法（用户批「这个可以修」）**：**不重建设备，让进程重来**——重建 device 要把 compositor 上每个 visual 一起重建，等于拆壳重装；`--guard-shell` 本就负责拉起。
  - `crates/muelle-canvas/src/device.rs`：`BeginDraw`/`EndDraw` 失败调 `note_if_device_lost()`，认 `D2DERR_RECREATE_TARGET (0x8899000C)` / `DXGI_ERROR_DEVICE_REMOVED (0x887A0005)` → `static DEVICE_LOST`；导出 `device_lost()`；单测 `is_device_lost_code()`。
  - `apps/dock/src/app.rs`：`with_app_then()` 末尾 `restart_if_device_lost()`（**所有窗口消息唯一入口，含 60ms `PLATE_LIVE_TIMER`，静止的 dock 也会发现**）→ trace 写 `gpu: el dispositivo se perdió; se reinicia el shell` → `exit(76)`。**别放 `tick()`**：它只在 `is_animating()` 时跑，静止不触发（第一次自测 20 秒没触发就是这个原因）。
- **判据（临时 `WINOVA_SELFTEST_LOST_DEVICE`，验完已删）**：`02:07:21.478 gpu 丢失` → `02:07:21.812` guard 拉起（**334ms**）→ `02:07:24.417 dock: correr=[…]` 完全恢复。干净构建后主 pid **12112**，`glass.log` 5 秒增量 **0**，测试见 §A。
- **已知边界（没修）**：启动 20 秒内就丢设备（`boot_guard::note_healthy` 之前）→ guard 判「根本没起来」走回退 explorer，属既有启动保护，不动。
- **代价 = 用户 02:10/02:12 拍板要解决的项**：进程重启 → 剪贴板历史清空。见 §F8，**只记录，未动代码**。

**⑫ 菜单栏左上角系统菜单 + 品牌单色图标（12-13 06:33–06:52，已落地，桌面态待真人验）**：用户「左上角导航栏要加一个类似 macOS 的东西，之前计划过，设计稿都有」+「把图标也放上去，下面一条杠、上面倾斜文件，用纯色」。
- 设计稿 = `docs/design/menubar-control-center-v1.html`（11-25 只做设计没写代码）。**02 节的核心是「点左上角出菜单」**：桌面态 = 关于/设置/睡眠/重启/关机/任务管理器/锁屏；应用态 = 该应用的动作 + 电源子菜单 + 锁屏。
- **用户 12-13 的新指令覆盖 11-25 的旧定调「左上角只有一段文字，不要 logo + 文字两件套」**：现在是 **图标 + 名字，共用一个按钮/一个 chip**。
- 落地：`menu::Kind::AppMenu=4`；`menubar::Action::App`（zone 从图标左缘起）；`app::OPEN_APP_MENU (WM_APP+41)` + `request_app_menu` + `App::open_app_menu/on_app_menu_command`；`update_menu_bar_app` 前台是桌面/自家窗口 → 名字固定 `"Winova"`。
- **命令编号坑**：应用态菜单不要复用 `CMD_OPEN/REVEAL/TOGGLE_PIN/QUIT_APP` —— `menu` 的快捷键字母表按桌面编号写，`CMD_QUIT_APP=4` 撞 `ICON_RENAME=4`，「退出 WorkBuddy」右边冒出个 **R**。改用 `CMD_APP_*=210..213` 再映射回 dock 命令。
- 电源三项**必须起线程**（`SetSuspendState` 到唤醒才返回、重启阻塞在注销），见 `spawn_power`。
- 品牌图标：`scripts/bake-brand-mark.py` 从 `assets/brand/winova-app.svg` 取形状（去掉玻璃底，只留倾斜文件 + 下面一条杠），headless Chrome 烘成 `apps/dock/assets/symbols/winova_{w,b}.bin`（64×64 预乘 BGRA，按壁纸明暗取白/黑）。菜单栏按 **20px** 画（状态项是 18；块状墨迹 18 会糊）。
- 判据：`menu.log` `open kind=AppMenu presented=13.3ms`；点 x=20（图标）与 x=44（名字）同分支；`cargo test -p winova` 118 passed；release 06:50:16、主 pid 5464 / StartTime 06:50:52。截图 `G:\Coding\tmp\mark-menu.png`、`mark-zoom2.png`。
- **未验证**：桌面态（要真实前台切到桌面，自动化做不了）。**PostMessage 关不掉菜单**：关闭路径是 `desktop` 的 16ms 轮询（`GetCursorPos`/`GetAsyncKeyState`）+ 主循环 `menu::route`，灌 `WM_KEYDOWN`/`WM_LBUTTONDOWN` 都没用；开发期清场只能 `winova.exe --quit` 让 guard 重拉。

**⑬ 托盘收尾 + 全局毛玻璃一个数 + 菜单按钮改成开关（12-13 07:00–07:24，已落地并实测）**：
用户三条指令：①托盘最左那个箭头不要了、图标间距跟功能图标统一、托盘软件关闭时图标缩小消失 + 左边图标右滑补位；②dock 再透一点、所有毛玻璃统一跟着改；③菜单按钮要「点开再点关」，现在再点只是又打开一次。
- **去掉 `Action::HiddenIcons`**（Windows 的「显示隐藏的图标」箭头）：`left_items` 只留 Task View / Widgets；`symbol::CHEVRON_*` 删除（`chevron_{w,b}.bin` 仍在，烘焙脚本没动）。托盘自己装不下时的 **overflow 圆点按钮保留**。
- **`TRAY_GAP = ITEM_GAP`**（6 → 16）：托盘块与状态项统一 32px 步距。
- **关闭动画走合成器，不是每帧重画**：`tray_seen: Vec<(Key, f32, IconImage)>` 记上一帧每个图标的左缘和像素；新一帧用 `slide_icon()`（Offset 关键帧，`ease_out_cubic` 0.20s = `motion::duration::OPEN`）把**左移的图标右滑回位**，用 `shrink_icon()`（Scale 1→0 + Opacity，`ease_in_cubic` 0.16s，`CenterPoint` 必须设到中心，否则缩向左上角）让**已经消失的图标在原地缩掉**。
  - 判据（探针 `G:/Coding/tmp/tray_close_probe.py`，往真托盘塞两个 `NOTIFYICONDATAW` 再删一个）：黄色警告图标 x **1316 → 1348**（正好 side+gap = 32），逐帧 32/69/104/141/177ms 采样，ease-out 前 72ms 已走 20px，180ms 后稳定；同帧可见旧图标缩小淡出（`probe-montage.png`）。
- **毛玻璃只有一个数**：新增 `muelle_ui::theme::FROST_ALPHA = 96`（原 `apps/dock/src/glass.rs` 里的 114 移过去并降一档）。`glass::tint`、`fileman` 右键菜单的 114 硬编码都改成读它。**没动**：文件窗口侧栏/路径栏（`window_*` 的 128/232、`glass_tint` 86/128、`frost::STRENGTH 0.6`）——那是另一种材质（12-10 用户拍板过的平衡），要一起压得另外说。
- **菜单按钮改成开关**（这条是**真 bug，不是行为偏好**）：
  - 主因一：`control_center::dismiss()` 原来在 bar 的点击处理里**直调** `with_center` → 里面 `with_gfx` 要对 `APP` 再借一次，而 bar 点击本身就在 `with_app` 里 ⇒ `try_borrow` 失败，**整段被静默丢弃**。改成 **post `CLOSE_ASKS`**（和 `toggle` 一样走自己的消息循环）。
  - 主因二：三个面板的「按压在外面」监视器读真实鼠标，**按下菜单栏也算外面** ⇒ 卡片在按钮的 UP 事件之前就自己关了，按钮再 toggle 一次就成了「只是又打开」。修法：`menubar::bar_contains(point)`（`BAR_WINDOW` + `GetWindowRect`），监视器里 `if outside && !bar_contains(point)`。
  - bar 点击开头先记 `Cards { settings, notifications, network }`，然后统一关所有卡片；只有原来没开的才 `toggle`。`AppMenu` 同理用 `menu_was_open`（`InputPicker` 早就这么做）。
  - 判据：`menu.log` 里 `cards=Cards { settings: true, … }` 出现即命中；探针 `bar_toggle_probe.py`/截图，四个按钮（应用菜单 x=44、控制中心 1712、通知 1736、网络 1640）**第二次按压屏幕像素大面积变化**（66457 / 167329 / 162843 / 118058），`cc.log` 留过一次 `close ask → hide open=true → anim 1.00→0.03` 的完整收尾序列（日志已删）。
- ⚠️ **`winova.exe --quit` 从 07:16 起不再让 guard 重拉**（三次只剩新进程、旧 exe 一直在跑）⇒ 我拿旧 exe 测了一轮，白费。**换 exe 后必须 `taskkill /PID <主pid> /F`**，`--guard` 会拉起新 exe（07:21:48、07:23:12 两次实测 5–6s 起来）。原因未查。

**⑭ 音量 HUD / 网络面板 / 通知面板统一收尾 + 去掉窗口阴影（12-13 07:33–07:48，已落地并实测）**：用户「音量HUD和网络HUD关闭都会有透明残留，用音量一样的方法实现；材质本来就是需要统一的，视觉效果一样才对」。
- **残留的真因不是材质，是「窗口级」的三样东西**：
  1. `DWMWA_USE_HOSTBACKDROPBRUSH` 属于**窗口**，不属于视觉树 ⇒ 玻璃不跟 `root.SetOpacity` 一起淡。HUD 在 `value<0.10` 关掉它、`0.05` 才 `SW_HIDE`，中间那段窗口仍在画磨砂底；**网络面板一行都没关过**（`grep` 只有 `true`），整个淡出过程都是一张满强度的磨砂板。
  2. DWM **投影**同样是窗口级的：`window_frame::apply` 之后没调 `without_shadow`，`menubar`/`control_center` 调了，这三个浮层没调 ⇒ 内容淡到 0 时仍留一圈圆角阴影板（和 12-12 控制中心那个「透明外框」同一个病）。
  3. `WM_CLOSE`（Esc / 外壳统一 dismiss）走的是**裸 `ShowWindow(SW_HIDE)`**：不淡出、不关 backdrop、不通知菜单栏 ⇒ 图标下面的 chip 永远亮着。
- **改法（三张卡同一套，一处不落）**：
  - `window_frame::without_shadow(hwnd)` 加在 `hud` / `network_panel` / `notification_panel` 的 `Panel::new`。
  - 关闭收尾**同帧三件事**：`set_host_backdrop(false)` + `card.SetIsVisible(false)` + `SW_HIDE`，阈值统一 `GHOST_OPACITY = 0.10`（HUD 删掉 `TAIL_HIDE`，网络从 `0.04` 提到 0.10）。代码里「关不掉 backdrop 也一定会连同窗口一起消失」⇒ **结构上不可能留板**。
  - `network_panel` 补 `host_backdrop` 字段 + `set_host_backdrop()`（照抄 HUD），`show()` 里重新打开并 `card.SetIsVisible(true)`。
  - 三处 `WM_CLOSE` 改成走 `hide()`（`hud` 走 `dismiss()`，顺带收起展开态）⇒ 淡出 + 清 chip。
  - 网络入场位移 `-6px → -8px`，与音量卡逐像素一致。
- **材质本来就是同一个**：两张卡都走 `Theme::card_fill`（`CreateHostBackdropBrush` + `glass::tint`，tint 读 `muelle_ui::FROST_ALPHA=96`），没有第二套配方，这次没动材质数值。
- 判据：`cargo test -p winova` **118 passed**；三张卡「开 → 关」逐帧截图无残留（`G:/Coding/tmp/{net,hud}-close-sheet.png`）；chip 前后对比 `G:/Coding/tmp/chip-proof.png`（打开时圆角高亮出现，关闭后 60ms 已消失，淡完仍无）；release **07:47:24**、主 pid **27588**。探针 `card_close.py`（真点击 + 抓帧）、`chip_probe.py`、`bar_map.py`（当前按钮 x：语言 1572 / 音量 1600 / 网络 1632 / 控制中心 1700 / 通知 1736，**托盘图标变了会整体左移，每次先跑 bar_map**）。
- 未动：控制中心（它 drop 与 `SW_HIDE` 本来就在同一批消息里，且它是大面板用实时 Mica）、`menu.rs` 那套截屏 plate（输入法选择器，另一种实现：抓屏 + 模糊 + `glass::tint`，本身无窗口级玻璃所以从没残留）。

**⑮ 玻璃换架构：HUD / 网络自己画玻璃（12-13 07:57–08:15，已落地并实测）**：用户「不用 Windows 的合成器，换架构」「循环抓屏很脏，应该有实时交互、高性能的办法」。
- **先做了一次排除性实测（很重要，别再重复）**：写了个独立探针（`G:/Coding/tmp/accent_probe.rs`，rustc 直接编译），白底黑条窗口 + 取景窗，在 **Windows 11 26300** 上试 `SetWindowCompositionAttribute` 的 `ACCENT_ENABLE_BLURBEHIND`、`ACRYLICBLURBEHIND`、再加 `DwmExtendFrameIntoClientArea(-1)`：**三种全是纯黑**（`accent-probe.png`）。⇒ Windows 已不再提供「实时模糊背后窗口」的接口，DWM 的 backdrop 只采壁纸。想实时只有读屏一条路，且必须 `WDA_EXCLUDEFROMCAPTURE`（截图里就没有卡片）。这条结论用户已知，不要再拿 DWM 材质去试。
- 结论：走「**玻璃是我们自己画的一张图**」：`Theme::card_fill_picture()`（scene.rs）返回 `(fill, picture)`，`gfx::picture_brush(&glass, w, h)` 把抓屏图按目标尺寸烘成 surface；HUD / 网络在 `show()` 里抓一次，之后不再碰窗口级材质。`DWMWA_USE_HOSTBACKDROPBRUSH` / `host_backdrop` / `set_host_backdrop` 全部删除。
- **踩到的坑（用户截图指出「玻璃后面的内容严重错位加没有模糊」）**：`backdrop::capture` 返回的是**降采样 4 倍**的图（`DOWNSCALE`），我一开始把 sprite 尺寸设成 `shot.width/height`（= 1/4），于是卡片左上角贴了张四分之一大小的清晰桌面小图，其余只有 tint，看起来就是「错位 + 没模糊」。修法：sprite 尺寸 = 窗口尺寸，`picture_brush` 里把图**放大**到目标尺寸再烘 surface。**以后接任何抓屏图都按这条走。**
- 另加守卫 `on_screen()`：窗口还开着时**绝不抓屏**，否则把自己的卡片拍进自己的玻璃，音量连续调节会越糊越花。
- 判据：`cargo test -p winova` 118 passed；`fix-hud.png` / `fix-net2.png` 里玻璃与卡片外的壁纸**边界对齐、连续模糊**，无接缝；开关逐帧无残留（玻璃随视觉树一起淡）。release 08:12、主 pid **18792**。
- 还没动：控制中心（大面板、多模块，要改成「整面板一张图 + 模块只留 tint」，另一步）。
- **`BLUR_RADIUS` 6 → 2**（用户「透明度我用2」，选自 `dock-blur-candidates.png` 的 r=6/4/3/2/0 对比）。注意：这是**全局**的，菜单/选择器/dock 底板一起变。用户 08:11 澄清「r2 模糊不是问题所在」，别再把 r=2 当回退项。
- **控制中心也换完了（08:18–08:26）**：它不能整面板一张图（模块之间有缝，一张整图会让缝里也出现玻璃 = 12-12 用户指过的「透明外框」）。做法：**打开时抓一次整面板**（`Center.shot`），`card()` 里每个模块用 `Glass::crop()` 从这张图里切自己那块（`backdrop.rs`，按 `DOWNSCALE` 取整，误差 ≤1 模糊像素），再 `gfx::picture_brush` 烘面。模块的 `Theme::card_fill` 全换成 `card_fill_picture`，`host_backdrop`/`set_host_backdrop` 删除。`card()` 是 `&self`，brush 存 `_plate_brushes: RefCell<Vec<_>>`，`show()` 里先 clear。
- 判据：118 passed；`cc-clean2.png` 里每张卡的玻璃与卡片外壁纸同高对齐（下方橙色带在卡内外同一条线），无接缝、无整块底板；`cc-baseline.png` 是对照（壁纸本身带假的「静音」卡片，别误判成 HUD 没关）。release 08:20、主 pid **19596**。


### C. 剪贴板 v1（已全部落地并实测，别当待办）

设计稿 `docs/design/clipboard-panel-v1.html`。要点：来源栏**按内容类型**过滤（不按进程）；底栏 34px；**队列要做**（红线只约束 AI 别模拟键鼠，不禁止软件发 Ctrl+V）；放大镜装饰**不要**；列表底部渐隐**不要**；白色模糊亮斑**不管**（用户 12-05 拍板"跟超级搜索统一就行"，两模式共用同一个 `plate` 和 `Palette::of(dark)`，不存在剪贴板专用材质，别再提调 alpha）。

- 数据层 `crates/muelle-shell/src/clipboard.rs`：全格式快照（文本/DIB/DIBV5/HDROP/HTML/RTF/注册格式）+ 双判据去重 + `restore()` + `dump()`；**纯内存不落盘**（Windows 也是，重启清空，只有 pin 落盘）；500 条 + **24MB** 双上限。**别再提 SQLite/redb**。
- `Entry.pinned` / `Summary.pinned`；`remove(seq)` / `set_pinned()` / `clear_unpinned()`；`clear()` 补 `bytes=0`；淘汰从**非 index 0** 的最旧未钉住条目开始。单测 20 passed。
- UI：48px rail、底栏"N 条 · M 钉住 · 大小"、预览底部三颗胶囊 `钉住/已钉住`/`删除`/`清空`（清空两次确认，第一次变红 `确认清空`，只清未钉住）、行右 13px 蓝图钉 `ClipGlyph::Pin`、`Ctrl+Delete`/`Ctrl+P`（`GetAsyncKeyState`，PostMessage 模拟不了，**仅代码审查**）。`text_style.wrap` 真换行；CF_DIB/CF_DIBV5 缩略图。`gfx::image_brush_masked` 原来建 `width×width` 面 → 60×180 竖图只画顶上正方形，已改 `width×height`。
- **Win+V / Alt+V 已接入并实测**：`hotkeys::install()` 注册 5 个组合（id 4=Win+V / 5=Alt+V / D/E/S），无 `el sistema no cedió` 行。Alt+V 连贴用记事本当靶子，正文 `R1-234701R2-234527R1-234859R2-234701` 顺序正确；自建 EDIT 窗口收不到粘贴（消息泵必须在建窗线程），别再调。

### D. 两次真重启事故（根因已查明并修，别重犯）

- `System/1074` 两次（22:57:25、20:09:53），发起者是 **`winova.exe` 自己**（`EWX_REBOOT`，`verbs.rs:64`），不是系统更新。
- 链条：搜索面板单击即执行 + `rail_hit()` 在 Search 模式返 None 让探针坐标落到列表行 + 执行过的动作进 `search-recent.json`，空查询时 recent 排第一行。铁证：文件曾写入 `[restart, OBS, shutdown]`，已清空，**别当基线**。
- 已修：电源六项不进 recent；首次点击只上膛（行变 `确认重启？再按一次 Enter · Esc 取消`），二次点击/Enter 执行；Esc 取消。**"第二次执行"至今未实测**（会真锁屏/重启，别试）。首行 client y=**119**，点 y=93 会落在 `操作` 组标题上——这是"点了没反应"的坑，不是 bug。

### E. 红线与协作规则（覆盖 §1.1 旧表述；换号后仍适用）

1. **禁止 AI 自己模拟鼠标/键盘**（`SetCursorPos`/`mouse_event`/`SendInput`）。用户原话："不要动我鼠标你个傻逼"。验证只走 `PostMessage`/截图/日志。**边界澄清**：只约束 AI 别打扰他玩游戏，**不禁止软件功能**——剪贴板队列由软件发 Ctrl+V 是正当的，别删。
2. 不劫持/注入/改别人进程内存/API Hook；唯一例外 `WH_KEYBOARD_LL`（已同意）。
3. **提交前必须问用户**。本轮问过，他没答就换号了 ⇒ **接手后 20 项仍全部未提交，先问再动**。
4. 破坏性操作**逐项点名授权**；"审查清单" ≠ 授权；概括授权无效；`legacy/` 不许删；删除走回收站并立刻复核。
5. **只改点名的东西**；用户拍板过的数值 = 常量；视觉改动每步出图，正文 3–5 行；有中间产物先给源文件，敲板再接前端。
6. 说"完成/已打开"必须带**本次操作**的硬判据（进程 StartTime / 句柄 / 像素 / 测试输出 / 日志行），未验证的单独列。
7. 偶发问题**不能跑三次就说修好**（50% 时三次全过有 12.5% 误判）；至少 10 次并指出崩在哪行。
8. 编译检查必须 `set -o pipefail` 并看 `EXIT=`，`| tail` 会吞退出码（犯过）。
9. **探针不能顺手把被测条件补上**：先读被测函数第一行（如 `open::activate_app` 首行会自己拉起 runtime，`--activate` 永远测不出"没有 runtime 能否启动"）。
10. 子代理**不传** `models.json` 里的自定义模型 id（→ HTTP 402）；不传 `model` 即继承主模型。
11. 用户称呼 **Nourisher**，助手自称**芽芽**；专业问题"结论 + 关键数 + 下一步"，不铺垫不复述。

### F. 未决 / 不要当已完成

1. **提交**：20 项未提交，等用户明确点头。要分块就按 ①剪贴板 ②fileman ③dock 音量/全屏。
2. **工具栏标题残影**：导航到短名目录时旧字浅灰残留（`cv-title-r3.png`）。整帧用 alpha≈196 覆盖而非清屏，半透明盖不住旧像素；修法要先画不透明底 → 丢玻璃透光。**取舍待用户点头**。
3. **`draw_rows` 偶发 138ms** → 接 `assets::Visuals` 异步。
4. **全屏弹音量 HUD（2026-12-06 15:38 用户新指令，未开工）**：用户指出 **Windows 自己的音量滑块在全屏下也会出现在屏幕下方**，因此怀疑"全屏不弹 HUD"这个取舍不成立。要求：①**先全网调研**有没有两全其美的办法（既不把独占全屏游戏踢回桌面、又能弹卡片）；②查不到可行路径就**放弃**全屏音量 HUD；③若结论是架构问题，给出换架构的方案。**只做了记录，一行代码没动。** 相关现状：`hud::show()` 首行 `fullscreen_app()` = `SHQueryUserNotificationState`（BUSY / D3D_FULL_SCREEN / PRESENTATION）+ `tracker::foreground_covers` 几何兜底，命中即只改数值不弹卡片（理由是"弹 HUD 和"不抢窗口"在独占全屏下互斥"，用户 14:23 曾认可，现被这条指令覆盖为待调研）。调研时注意区分：Windows 系统 OSD 走的是 `ShellExperienceHost` 的独立分层窗口 + 不参与 DWM 独占合成，与自绘 `WinovaHud` 的路径不同。
5. **UAC 取消/拒绝路径**的报错文案未测（那次点了同意）。
6. `Ctrl+Delete`/`Ctrl+P` 键盘路径只 review；框选（桌面+fileman）未真人实测。
7. 旧遗留：用户说过"回收站好像有点小问题，待会儿跟你说"——**至今没描述，别猜别动手**。缩略图锯齿建议**不修**；Alt+Tab 与 P6 一起做。
0. **接管后 Win+Shift+S / PrintScreen 截图失效（12-13 03:10 用户报，诊断中断，未修）** —— 见 §A0②。这是用户换号前**最后一件**、也是唯一在查的活。先复现拿判据，别直接归罪 P6（本机 UWP 协议激活本来就有 `0x80040900` 的老问题）。
8. **剪贴板历史丢失：按退出原因区分（用户 2026-12-12 02:10 + 02:12 拍板，只记录未动代码）**：
   - 02:10 原话「剪贴板历史会清空 这个不可接受。先记住，然后想办法吧」；02:12 澄清「关机剪切板消失，那当然可以理解啊。驱动更新剪切板没了，那肯定不能接受啊！别人也不知道驱动更新会把剪切板搞没呀，就是别人正常使用，只不过更新了一下驱动，剪切板没了，那肯定不行呀」。
   - **正确约束形状**：用户主动关机 / 退出 → 清空可接受（Windows 自己也是）；**意外重启（GPU 设备丢失自愈 `exit(76)` → `--guard-shell` 重拉、崩溃等）→ 静默全丢不可接受**，用户在不知情的情况下更新驱动就丢历史。别记成「任何重启都不许丢」，也别再说「重启清空属正常」。
   - 现状纯内存 500 条 / 24MB。方向：意外退出路径落快照、下次启动恢复，正常退出才清。**没有授权实施**。注意与 §C 旧拍板的张力：§C「纯内存不落盘 / 别再提 SQLite·redb」仍有效，动手前先问用户是否推翻；pin 已有落盘路径可借（`crates/muelle-shell/src/clipboard.rs`）。
9. **玻璃的终极形态：又要实时、又要能进截图（用户 2026-12-13 09:00 点名"记住就行了"）**：
   - 现状已定案：卡片玻璃 = **打开那一刻抓一帧**（`backdrop::capture` + `Theme::card_fill_picture`），不是实时；抓屏时用 `backdrop::Hidden` 把自家 overlay 类名临时排除（`WDA_EXCLUDEFROMCAPTURE` + `DwmFlush`），否则切卡时会拍到上一张卡的淡出帧（08:50 已修，A/B 卡内 mean |Δ|=0.88/765）。
   - 用户要的是：**实时**（壁纸/后面的窗口动就跟）+ **卡片照旧出现在截图/录屏里**。这两条现在互斥：持续抓屏会拍到自己 ⇒ 卡片必须永久 `WDA_EXCLUDEFROMCAPTURE`（dock 就是这样，代价是截图里没有它）。
   - 未验证的两条思路（下次开工从这里起，别从零想）：①**检测别人在截图时临时放开亲和性**（Win+Shift+S / 微信截图 / Game Bar 都会先建自己的 overlay 窗口，可 `SetWinEventHook` 或 `EnumWindows` 探到；放开的那几帧允许一次自拍残留）；②**混合材质**：DWM host backdrop 给实时壁纸层（它本来就只采壁纸、且不含自家窗口）＋ 一张"窗口层"快照叠上去，壁纸动、窗口内容停在打开时。注意 host backdrop 是窗口级、不跟视觉树淡出（这正是 12-13 那轮"透明残留"的成因），要用就得连窗口一起淡。

### G. 环境 / 工具坑（本轮新增）

- **bash (Git Bash)**；从 bash 调 `pwsh -File` 被拒；本会话另一个终端工具直接 `exit -1`，`wmic` 不在 ⇒ 进程查询用 `tasklist` / Python `ctypes`。Windows 斜杠开关用 `MSYS_NO_PATHCONV=1`。
- 启动 GUI：`python subprocess.Popen(..., creationflags=DETACHED_PROCESS|CREATE_NEW_PROCESS_GROUP)`（`CREATE_BREAKAWAY_FROM_JOB` 报 os error 5，别加）。`cmd //c start` 只开交互 cmd。
- 探针在 `G:/Coding/tmp/`：`keyprobe.py`（Consumer 页 Raw Input + shell hook，被动收事件、不碰键鼠）、`levelwatch.py`（读扬声器电平）、`volwatch.py`、`clip_full.py`、`clip_np.py`、`fm_shot.py`。`PrintWindow` 抓后台窗口常是旧帧；状态探针更可靠。PostMessage 坐标是**客户区**。
- **`rustfmt apps/fileman/src/main.rs` 会顺着 mod 树重排整个 crate**（波及 300+ 行）；只对目标 diff 跑 `rustfmt --check`，别直接 fmt。
- `WINOVA_KEY_DUMP=1` 会逐键写 `trace.log`（诊断用，当前实例**没开**）；`WINOVA_REGION_DUMP=1` 才写 `region.log`。`WINOVA_SEARCH_DUMP=1` 导视觉树。
- 用户级 memory 存在 `C:\Users\Administrator\.workbuddy\user-<uuid>-personal\`，**绑定账号，换号带不走** ⇒ 协作规则已全部抄进本文 §E。

### H. 换号接手第一件事

1. **先读 §A0**（12-13 凌晨的变化）：P6 完全接管已落地，explorer 不再驻留，Win+Shift+S / PrintScreen 截图失效是用户在查的活。
2. `tasklist` 核对 `winova.exe`；不在就从 `target/release/winova.exe` 起，并核对 exe mtime（现值 12-13 00:35:47）晚于最后一次源码改动。
3. **不要 commit，先问用户。** 确认 43 项改动仍在（`git status --short`）。
4. 按用户新指令做事。**P6 已做完**（别再动 `Winlogon\Shell` / IFEO / Run，除非用户要回滚——回滚是 `winova.exe --restore-shell`）；仍别碰壁纸层 / 提权 UAC 测试。
5. 任何"已验证"的说法都要当次拿到硬判据；别把本轮的 PID 当现值。
6. **本话锋的教训**：连续 6 次给 Dock 缩略图打补丁、每次用户都带回一个新 bug（卡死、放大态消失、卡片瞬移）。用户火大。以后**结构性根因没解决前，不要用"藏/缩/延时/hide"这类绕过式补丁试错**——先把能想到的代价摊开让用户选，再动手。

---

## 0. 30 秒摘要（2026-12-04 13:03，**已被 §0.0 覆盖**）

- **Winova（新窗）**：用 Rust 写的 Windows 外壳替代（Dock + 顶部菜单栏 + Launchpad + 桌面 + 小组件 + 托盘 + 音量/媒体 HUD + 自研文件管理器「寻访」），目标是把 `explorer.exe` 从登录链路里拿掉。
- 仓库：`G:\CodeProject\AdvancedUI`（**git 仓库**，分支 `main`，提交身份 `Muelle <muelle@local>`）。HEAD `c277e47`，**工作区全未提交**（58 项：38 个 M、20 个 ??）。**没 commit、没暂存。**
- 正式程序：`target\release\winova.exe` **12-04 00:39:22 重建**、`winova-fileman.exe` **12-03 23:18:51 重建**。当前 dock 是 **12-04 11:37:54 开机自启的 3 个进程**（PID 11468 主 / 9444 `--guard` / 1904 `--guard-shell`）；开机时间 11:30:48。加载路径实测就是 `G:\CodeProject\AdvancedUI\target\release\winova.exe`，且**没有任何 .rs 源码 mtime 晚于 exe** ⇒ 跑的就是最新版（用户 12:30 怀疑不是，已证伪）。构建时若用了 `CARGO_TARGET_DIR=/d/cargo-target`，产物在 D 盘，**必须 cp 回 G 盘 `target/release/`**。
- 这台机器已装 **IFEO 钩子**，`explorer.exe` 起不来（分流转成 fileman）；`Winlogon\Shell` **仍是 explorer.exe**（并存模式，没真正切 shell）。DPI = 96 / 100%，1920×1080。
- **当天成果全部未提交**，细读 §7.1–§7.5：前四批见旧版摘要（shellhost、寻访访达化、高亮/回收站/启动台刷新、ZCode 残留清除）；**第五批（本轮 22:30–23:40）**：
  1. 桌面删除确认框闪到后面 + Dock 卡死 → 改走 worker、`dialog_owner()` topmost（§7.4）。
  2. 寻访拖出光标 → OLE `GiveFeedback` 返回 `DRAGDROP_S_USEDEFAULTCURSORS`；启动台上我误加的光标代码已全部回退（§7.5）。
  3. 动效统一第一步：`muelle-core::motion`（曲线/时长/弹簧 token，Apple 官方 default 曲线）+ 3 处手写 ease-out 合并（§7.5）。
  4. Dock 抗锯齿：**根因是 160px surface 缩到 48px、DComp 无 mipmap**，改成按 `magnified_size` 请求；像素过渡 0-1 → 2-3 个（§7.5）。
  5. 应用开/关后圆点和跳动延迟：`SYNC_TIMER` 被连续 shell 消息无限 debounce，加 120ms 上限 `App::request_sync`（§7.5）。
- **12-04 00:30–00:40 第六批（未提交，§7.5.2）**：`PanelClock` 合并 5 个面板的入场时钟（顺带修好网络/通知面板从不检查 `reduce_motion` 的 bug）；5 个面板 ω 统一到 `motion::omega::PANEL`（30，搜索面板原 52）；圆角统一到 `muelle_ui::SHEET_RADIUS`（20，菜单 8 / HUD 13 有意差异不动）。**字号表整理被 429 打断，没做。**
- **12-04 22:20–23:20 第七批（未提交）**：小组件**可增删**。①`widgets.json` 加 `hidden` 列表（旧文件无此键 = 什么都没删）；②桌面卡片 hover 出右上角 ×，点掉即移除、不留空位；③桌面右键「小组件…」打开**图库面板**（新文件 `apps/dock/src/widgets/gallery.rs`，分层窗口 + 抓屏玻璃，604×232，5 张 96px 预览，点一下加回默认空位、拖出去在落点创建并跟随拖拽）。**不做尺寸分档**（用户 22:58 明确否掉："现在的组件只有那么大"），也**没有显示开关**（"显示开关这个就很蠢"）。诊断 `WINOVA_GALLERY_PROBE=1`。测试 127 passed。
- **用户在换号前的三条未决**：①「回收站好像有点小问题，我待会儿跟你说」——**问题至今没描述，别猜别动手**；②缩略图锯齿要不要换实现（我建议不做，等他定）；③字号表整理（他已说「那你整理这张表吧」，动手前先出表给他看）。
- **换号后给的开工顺序**：以 §9 / §12 为准，先核对基线（55 项、65+125+110+9+1 passed、dock 11:37:54）；别猜回收站、别 commit、别碰 `Winlogon\Shell`。
- **不要擅自 commit**。换号后第一件事是核对基线，不是改代码；提交前必须问用户。

---

## 1. 用户与协作规则（违反会被骂）

用户自称 **Nourisher**；助手自称 **芽芽**。全程中文。专业问题按"结论 + 关键数 + 下一步"回答，不铺垫、不复述。

### 1.1 绝对红线

1. **禁止 AI 自己模拟鼠标/键盘**：不 `SetCursorPos`、不 `mouse_event`、不 `SendInput` 去操作用户的机器（用户原话："不要动我鼠标你个傻逼"）。验证交互只能用 `PostMessage` 给自家窗口、截图分析、或读日志。**2026-12-05 23:00 用户澄清边界**：这条约束的是 AI 别打扰他玩游戏，不是禁止 Winova 的功能；剪贴板队列按顺序连贴时由软件发 Ctrl+V（`search_panel::send_paste`）是正当功能，别删。启动/关闭程序本身不算模拟输入。
2. **不劫持、不注入、不改别人进程内存、不 API Hook**。唯一例外：`WH_KEYBOARD_LL`（用户已同意，不注入），用于 Win 键/热键。
3. **不轮询系统状态**；UI 线程不做 IO/缩略图解码；不做实时高斯模糊；常驻外壳不引入 webview（唯一例外：按需启动的 `apps/settings`）。
4. **工具只装 `G:/Coding`**（cargo home `G:/Coding/rust/.cargo`）。
5. **视觉参数不让用户拍板**：做成配置项，默认值自己定；视觉改动每一步必须出图。
6. **未明确确认前不改文件**；「先探讨」只讨论；「选了某个选项」不等于批准。
7. **清单没做完不打包**（发布/交付前把清单跑完）。
8. **审查清单 ≠ 授权删除**；`legacy/` 不许删，除非用户逐项点名。删除走回收站并立刻复核。
9. **不装 glint / PowerToys / Everything**；能用开源轮子就用开源（许可必须允许修改与开源）。
10. **子代理不传第三方 `models.json` 里的自定义模型 id**（会 HTTP 402）；当前纯 API 计费，不传 `model` 即继承主模型。
11. **背景单层**：全屏/覆盖层只用一层真实模糊 / 纯色 / 蒙版，禁止叠加渐变光雾。
12. **不做壁纸层、桌面图标层**（用户用 Wallpaper Engine，不为 WPE 适配）。例外：拿掉 explorer 后要自建 `Progman`/`WorkerW` 让 WPE 挂壁纸——那是壳层兼容，不是"做壁纸层"。

### 1.2 工程习惯

- 只改点名的东西，不顺手优化；用户拍板过的数值 = 常量。
- 视觉改动：每步出图，正文压 3–5 行。
- 交付 = **`--release`**；只编 quick 不算交付。核对 exe mtime 晚于最后一次提交。
- `cargo fmt --all` 会重排全仓库（本来不是 rustfmt-clean），**只对改动文件跑 rustfmt**。
- 提交前必须问用户（"别擅自 commit，先问用户"）。`sample/icon-layout.ai`、`logs/*.reg` 不入库。
- 说"完成/已打开"必须带本次操作的硬判据（进程 StartTime、窗口句柄/类名、像素值、测试输出）；未验证的单独列，别混进"已完成"。

---

## 2. 机器现状（交接时）

| 项 | 值 |
|---|---|
| OS | Windows 11 Pro 10.0.26300 |
| 屏幕 | 1920×1080 |
| 仓库 | `G:\CodeProject\AdvancedUI` |
| G 盘 | 954G，**约 51G 可用（95% 已用）**——编译报 `os error 112` 先查磁盘 |
| 工具链 | `stable`（`rust-toolchain.toml`），edition 2024，workspace 版本 0.1.9 |
| 许可证 | AGPL-3.0-or-later（Muelle MIT 部分见 `LICENSE-MUELLE`） |
| dock 实例 | **12-04 11:37:54 开机自启**，release，3 个 `winova.exe`：PID 11468（主）/ 9444（`--guard`）/ 1904（`--guard-shell`）。开机 11:30:48。**加载 G 盘正式 exe，源码 mtime 全部早于 exe ⇒ 最新版已核实** |
| fileman | 未运行；`target/release/winova-fileman.exe` **12-03 23:18:51** 重建（含 `GiveFeedback` 修复） |
| 应用缓存 | `%LOCALAPPDATA%\Winova\apps.json` 22:05 重建，**244 条、无 ZCode、无重复的 VS 注册项** |
| 测试基线（12-04 13:03 重跑） | `cargo test -p winova -p muelle-core -p muelle-shell -p winova-fileman` = **65 + 125 + 110 + 9 + 1 passed**，0 failed |

### 2.1 已装的系统钩子（重要，别重复装）

- **IFEO 钩子**：`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe` 的 `Debugger` = `G:\CodeProject\AdvancedUI\target\release\winova-fileman.exe`。
  - 任何 `CreateProcess("explorer.exe")` 都会变成跑 fileman；`explorer` 进程一个都起不来。
  - 无参 `explorer.exe`（登录时 `userinit` 干的）→ fileman 识别为"shell 请求" → `become_shell()` 拉起 `winova.exe` 后静默退出。
  - `/select,<file>` → 打开 fileman 并选中文件；`/factory,{CLSID} -Embedding` → 丢弃（接住反而更糟）。
  - 回滚：`winova.exe --restore-ifeo`（需要管理员）。原始值备份在 `%LOCALAPPDATA%\Winova\ifeo-original.json`。
- **shellhost 注册**：HKCU `CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32` → `G:\CodeProject\AdvancedUI\target\release\winova_shellhost.dll`，`ThreadingModel=Both`。这是 `SHOpenFolderAndSelectItems` 的宿主。
- **Guard**：`HKCU\...\Run` 里的 `--guard-shell`。dock 从未出窗 20s → 恢复 shell；出过窗后崩 4 次探测 → 重启 dock；连续 3 次开机失败 → 退回 Explorer。
- **并存模式**：`Winlogon\Shell` 仍是 `explorer.exe`（只是起不来）。真正切 shell 属于 roadmap P6，做错会黑屏，别碰。

### 2.2 日志与状态文件

- 日志目录：`%LOCALAPPDATA%\Winova\`：`shellwindows.log`（COM 调用链）、`com-host.log`、`hooked.log`（IFEO 每次拦下的 argv）、`starts.log`、`desktop.log`、`fullscreen.log`、`menu.log`、`trace.log`、`crash.log`。
- 配置：`%APPDATA%\Muelle\config.json`。
- Launchpad：`%LOCALAPPDATA%\Winova\launchpad.json`；小组件位置 `widgets.json`；天气 `weather.json`；通知/搜索最近记录在同类路径。
- 索引：`%ProgramData%\Winova\index-v1.bin`（走 SYSTEM 计划任务时）。
- 主题：启动时**系统明暗是权威**，`config.json` 的 `dark` 会被覆盖写回。要测深色改 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize` 的 `AppsUseLightTheme` / `SystemUsesLightTheme` = 0 再重启，测完改回 1/1。

---

## 3. 仓库地图

```
apps/
  dock/        winova.exe —— 主壳：Dock、菜单栏、桌面、Launchpad、小组件、
               托盘、HUD、控制中心、通知中心、网络面板、搜索面板、热键、guard
  fileman/     winova-fileman.exe —— 自研文件管理器（单 HWND + DComp）
  index/       winova-index.exe —— MFT/USN 文件索引服务（命名管道，SYSTEM 计划任务）
  settings/    winova-settings —— Tauri 设置窗口（npm build 后编 Rust）
  shellhost/   winova-shellhost.dll —— COM 宿主（CLSID_ShellWindows + IWebBrowserApp）
crates/
  muelle-canvas/  D2D + DComp 画布、像素读回
  muelle-core/    无 Windows 依赖的 dock 逻辑（弹跳、genie、放大、布局）
  muelle-config/  配置读写
  muelle-index/   索引格式与查询
  muelle-shell/   平台能力：appbar、应用枚举、托盘、音频、亮度、桌面宿主、
                  file_actions、file_assoc、darkmode、hotkeys 支撑、tracker、通知…
  muelle-ui/      视觉语言：Theme/Palette/Metrics、菜单与列表绘制、图标
  policy-config/  IPolicyConfig（默认音频设备）
  win-context-menu/ 原生右键菜单（vendored，MIT/Apache）
docs/            design/（设计稿）、screenshots/、roadmap-solo-shell.md、THIRD-PARTY.md…
scripts/         grab.py / post-message.ps1 / list-windows.ps1 / perf-probe.ps1 等
legacy/          历史代码，禁止删除
spikes/          实验程序（不能整体 `cargo check --workspace` 通过，spike_menu 有旧 API）
```

`.claude/skills/` 下有三份必读 skill：`winova-verify`（验收）、`winova-visual`（视觉规范）、`winova-shell-ops`（动 Explorer/注册表前的审批与回滚）。

---

## 4. 构建 / 运行 / 测试 / 交付

### 4.1 三档构建（选错就是浪费小时）

| 档 | 命令 | 改一个文件 | 用途 |
|---|---|---|---|
| 类型闸门 | `cargo check -p winova` | ~2.6 s | 改代码时反复跑 |
| 日常 | `cargo build --profile quick -p winova` | ~9 s | 要截图、手测、看动画 |
| 交付 | `cargo build --release -p winova` | ~31 s | 交付、量性能、判"卡不卡" |

- release 是 `lto = "thin"` + `codegen-units = 16`，**不开 incremental**；别换 lld/fat LTO（实测无收益）。
- fileman 同理：`cargo check -p winova-fileman` / `--profile quick -p winova-fileman` / `--release -p winova-fileman`。
- 测试：22:00 实跑 `cargo test -p muelle-shell -p winova-fileman` = **110 + 9 passed**（0 failed）；`cargo test -p winova` 上一次记录 125 passed / 8 ignored。`cargo test --profile quick` 不可用（quick 继承 `panic=abort`）。
- `cargo check --workspace` **会失败**在 `spikes`（旧 API），这是已知的，不属于你的改动。

### 4.2 运行与重启

```bash
cd G:/CodeProject/AdvancedUI
df -h /g                                  # 先看磁盘
taskkill //IM winova.exe //F              # 会锁定 release 构建；guard 会恢复任务栏
./target/quick/winova.exe                 # 日常
./target/release/winova.exe               # 交付验证
taskkill //IM winova-fileman.exe //F      # 锁 fileman.exe 时
```

- 从 Git Bash 直接 `./target/release/winova.exe &` 拉起的进程可能随对话/会话结束被杀。**要用户长期在跑，用独立进程重启**：
  ```bash
  powershell -NoProfile -Command "Start-Process -FilePath 'G:\CodeProject\AdvancedUI\target\release\winova.exe' -WorkingDirectory 'G:\CodeProject\AdvancedUI'"
  ```
- `taskkill` 杀一次会结束 dock 的 3 个进程（主进程 + 子进程）。
- Git Bash 会把 `/FI`、`/PID` 当路径：用 `//FI` 或 `export MSYS_NO_PATHCONV=1`。
- GUI 子系统的 `println!` 全丢；诊断用 `eprintln!` + 重定向 stderr 到文件。fileman 启动会往 stdout 打 `backend: GPU`。
- `ADVUI_KEEP_TASKBAR=1` 启动 dock 时保留任务栏（开发/截图用）。

### 4.3 dock 命令行入口（`apps/dock/src/main.rs`）

`--quit` / `--restore`（还任务栏）/ `--open <path>` / `--install-shell` / `--restore-shell` / `--autostart on|off` / `--guard` / `--restore-ifeo`。

### 4.4 shellhost 的部署（DLL 被 WorkBuddy 锁）

```bash
CARGO_TARGET_DIR=G:/Coding/tmp/sh_build cargo build --release -p winova-shellhost
mv target/release/winova_shellhost.dll target/release/winova_shellhost.dll.bakN
cp G:/Coding/tmp/sh_build/release/winova_shellhost.dll target/release/
```
改名被锁文件可以成功；**WorkBuddy 重启后**才会加载新 DLL，重启后可删 `.bak8`。

---

## 5. 架构关键事实

### 5.1 渲染

- 单栈：**Direct2D + DirectComposition**。不引 wgpu / WebView / Electron / .NET（设置窗口 Tauri 是唯一例外，按需启动）。
- 共享绘制层 `crates/muelle-canvas`；视觉参数一律从 `crates/muelle-ui` 的 `Theme`/`Palette`/`Metrics` 取，禁止在业务代码里写裸颜色。
- 弹出面板（右键菜单、设置窗）是**分层窗口**：`WS_EX_LAYERED` + DIB，`UpdateLayeredWindow(ULW_ALPHA)` 一次交付像素/位置/可见性。坑：`ULW_ALPHA` 只更新位图，`present` 末尾必须 `ShowWindow(SW_SHOWNA)`；改状态不重绘 = "点了没反应"。
- `WS_EX_NOREDIRECTIONBITMAP` + 合成树窗口首帧不含合成树（"透明框"真因），只能换结构（已换分层窗口）。
- 玻璃：`glass::tint(tone)` 单参数，`SURFACE_ALPHA=114`，单层模糊，不叠渐变。
- **dock 窗口不能带 `WS_EX_LAYERED`**：分层窗口拿不到 DWM 的 host backdrop，`CreateHostBackdropBrush` 返回一张全黑底，浅色 tint(114) 叠上去正好是 (110,110,111) 的实心中灰——这就是"dock 根本不像毛玻璃"的真因（2026-12-03 修）。现在 visual 窗口只留 `WS_EX_TRANSPARENT`，`wndproc` 对它的 `WM_NCHITTEST` 回 `HTTRANSPARENT`（让点击落到上层的 input 窗口或再往下；**非 visual 的窗口必须显式走 `DefWindowProcW`**，否则末尾的 `LRESULT(0)` = `HTNOWHERE` 会让整条 dock 不吃点击），input 窗口叠在它上面。
- **`HTTRANSPARENT` 只在同线程窗口之间穿透，跨进程不穿透**（2026-12-04 21:00 踩第二次，`desktop.rs:250-255` 早有结论）。visual 窗口比 bar 高 ~170px（`room_rise + LABEL_ROOM + SHADOW_ROOM`，为的是图标尺寸改大时不重排窗口），那圈空白会**吞掉背后应用窗口的点击**——表现是"屏幕下半部分点不了，但 dock 自己还能用"。修法：`App::fit_hit_region()` 用 `SetWindowRgn` 把 visual 的窗口区域收到**bar 本身**（不是整个窗口矩形）：静止 = `bar ± (SHADOW_ROOM + icon/2)`、上边界就是 `bar.top`；hover/拖拽 = 再加 `LABEL_ROOM + rise`（上）与 `max_growth/2`（左右）。区域外的点根本不进 dock 的命中链。**注意 region 同时裁剪绘制**（试过 10×10 区域，整条 dock 消失），所以横向/下方必须留够阴影——但**上方那个 23px 的柔影可以不要**：裁掉肉眼看不出（对比过放大图），换来的是工作区底边（`SPI_GETWORKAREA` = 995，bar 顶 1003）整条可点。**别再用 `window_zone` 算区域**：那个矩形是给"图标尺寸改大不重排窗口"预留的，比 bar 宽 258px、高 170px，全用它就等于恢复原 bug。
  - **这段被误回滚过一次（2026-12-03 12:47）**：当时以为它导致整屏闪黑，其实是 PS 被 `game_window()` 当游戏切分辨率（真因已修）。12-04 17:30 用户报"dock 又不透明"，实测底色又回到 (110,110,111)，代码里 `WS_EX_LAYERED` 又挂回去了。**看到这条就别再删，闪黑去查 `has_window_frame()`。**
  - **区域上限要算上"弹跳"（2026-12-05 15:35 修）**：`lifts`（`bounce::lift`，峰值 `icon * BOUNCE_HEIGHT` 0.5 ≈ 22px）会把图标顶出 bar，但 `above` 原来只在 `open`（hover/拖拽）时抬高 ⇒ 弹跳期间图标头被 bar 那条线削掉（用户报"弹跳被截断"）。现在 `self.bounces` 非空时按**整个 hop 的峰值**留高度（不是当前 lift，避免逐帧 `SetWindowRgn`），并在 `start_bounce()` 与 `bounces.retain` 变空时各补一次 `place_windows()`——帧只动场景，不会重排窗口，区域不会自己更新。实测：静止区域顶 = bar.top 1003，弹跳中 881（+122 = SHADOW_ROOM + LABEL_ROOM + 22）。
  - **开机后 dock 不透明 ≠ LAYERED 又回来了（2026-12-05 15:20 查）**：开机（Run 键）启动的那一份，窗口创建时**桌面壁纸层还是空的**（本机壁纸由 Wallpaper Engine 画进 `WorkerW`），DWM 就把 host backdrop 记成黑色，之后**永不修复**——`DwmSetWindowAttribute` 在活着的窗口上重设返回 `S_OK`，截图仍是 (110,110,111)，已在坏窗口上实测。手动启动（壁纸已在）从来是好的。修法：`App::run()` 建窗口前 `wait_for_backdrop()`，用 `backdrop::capture` 采屏幕中部 320×180，等到有非黑像素或 3s 上限；证据写 `%LOCALAPPDATA%\Winova\glass.log`（`desktop_painted=… waited=…ms` + `host_backdrop=Ok/Err`）。手动启动实测 `waited=2~6ms`，等于不延迟。

    > **2026-12-05 20:40 修正 —— 上面这条的判据和上限都是错的**：「等到有非黑像素或 3s 上限」在开机那次实测 8 秒仍 `max=0`，到点照样建窗 → 永久灰；而「一帧非黑」会被**正在消失的旧外壳窗口**骗过（读到 `max=47` 也照样灰）。现在的条件（连续 10 帧稳定非黑 / `is_claimed()` / WPE 不在跑 5 秒放行 / 20 秒硬上限）见 **§5.17**。`ShellAppRuntime` 抢 `Progman` 只是并发现象，**不是**变灰的原因。
  - **同一条 bug 的真因在更前一步（2026-12-05 18:20 再查，用户报"又变灰"）**：登录后桌面还没有主时，`ShellAppRuntime.exe`（pid 可用 `QueryFullProcessImageName` 确认）会**自建一个 `Progman`，而它没有 `WorkerW` 子窗口**。没有 `WorkerW`，Wallpaper Engine 就无处挂载，屏幕上是真黑。旧代码的 `yield_desktop()` 在 `App::sync_desktop_layer()` 里，也就是**窗口建好之后**——那时 host backdrop 已经锁成黑，白等。所以"开机必灰"不是运气问题，是每次都会发生的顺序错误。
    - 现修法（顺序）：`App::run()` 里在建任何窗口**之前**调 `wait_for_backdrop()`，它先判断 `shellapp::owns_desktop()` → `yield_desktop()` 拿回类名 → `DesktopHost::create_if_absent()` 自建 `Progman`/`WorkerW` 并 `show()`（不 `show` WPE 的子渲染器不画）→ 然后才等壁纸；返回的 host 交给 `App`（`desktop_host: desktop`），`sync_desktop_layer` 改成"host 已存在就只负责把图标层起来"，不再自己造。
    - 时限 3s → **8s**：WPE 也是 Run 键启动，3 秒时通常还在加载首张壁纸。
    - 判据：① `DesktopHost::is_claimed()`——`WallpaperEngineParent` 属性 **或** 子窗口 `WPEDesktopDX11Window` / `WPEVideoWallpaper`（新版 WPE 不再设那个属性，只认属性会永远 false，2026-12-05 实测）；② 像素非黑，只在 3 秒后作为兜底，防止没装 WPE 的机器卡满 8 秒。
    - 复现方式（不用重启电脑）：杀掉全部 `winova.exe` → 1 秒内 `ShellAppRuntime.exe` 必然抢到 `Progman` → 再启动即得开机现场。实测日志 `runtime_desktop_liberado=true` / `host_creado=true`，dock 透出壁纸。
    - 尚未验证：真·登录路径（WPE 完全没起的头几秒）。8 秒以内 WPE 起不来仍会灰，届时把上限再抬，或改成"壁纸就绪后重建 visual 窗口"。
- 控制中心"透明底" = Win11 Mica → 必须 `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_NONE`；卡片不画阴影。
- **dock 靠什么知道应用开了/关了（2026-12-04 18:58 修）**：`RegisterShellHookWindow` 的 `HSHELL_WINDOWCREATED/DESTROYED` 只有 explorer 在跑时才广播，本机没有 explorer ⇒ **从来收不到**。dock 原来只在启动、最小化/还原、前台切换、虚拟桌面 cloak 时才 `sync()` 重读窗口表，于是：关掉的应用图标一直挂着（连运行圆点都不掉），点图标启动的跳动要跑满 `LAUNCH_BOUNCE_LIMIT=10s` 才停。现在多挂一个 `SetWinEventHook(EVENT_OBJECT_CREATE..EVENT_OBJECT_HIDE)`（`WINDOW_HOOK`），回调里只做 O(1) 过滤（`GWL_STYLE & WS_CHILD`、`GWL_EXSTYLE & WS_EX_TOOLWINDOW` 丢子窗口/工具窗），命中就 `request_sync(40ms)`，由既有 120ms 天花板合流。实测：窗口 CREATE→`sync` 53ms、DESTROY→`sync` 43~64ms 且新窗口表已更新。空载 CPU 三进程合计 0.31% 单核/10s。
  - **关掉的应用图标还会留在 dock 上，这不是延迟**：roster 把"刚关掉的未固定应用"放进 `recent`（`MAX_RECENT=3`，`config.showRecents` 开时画在分隔线之后、macOS 那套）。要它立刻消失就得关 `showRecents` 或砍 `MAX_RECENT`，别去查同步。

### 5.2 Z 序与无 explorer

- Z 序链：`CARD×N > HIT（点击层）> DESK > 自家 Progman > runtime Progman`。`SetWindowPos(hwnd, Some(ref))` 是把 hwnd 放到 ref **下面**。
- `reassert_now` 每趟都跑；**重排必须幂等**，任何无条件搬动都会变成全屏重合成闪烁。空闲 `desktop.log` 必须零增长。
- 无 explorer 时：`SPI_SETWORKAREA` 自管；`WM_DISPLAYCHANGE` 先 `fit_to_screen()`；WPE 自建 `Progman`/`WorkerW` 并响应 `0x052C`。
- 托盘只由主人告知（`Shell_NotifyIcon` → `WM_COPYDATA`）；程序退出什么都不发，必须 2.5s `sweep()`。协议：Electron 系（QQ/微信4/WorkBuddy）纯 v3，v0/v3 DOWN+UP 都发，v4 才发 `NIN_SELECT`。
- **第三方菜单被菜单栏压下去（2026-12-05 15:20 修）**：托盘右键后菜单栏 `set_topmost(false)` 退出 topmost 带，靠 `TRAY_MENU_TIMER`（200ms）轮询 `tracker::menu_in_mode()`（= `GUI_INMENUMODE`）判断菜单还在不在——**这个标志只有原生菜单会置位**。WorkBuddy 这类自绘菜单是一个普通 `WS_POPUP` 顶层窗口，标志永远是 0 ⇒ 200ms 后判定"菜单关了"就把菜单栏重新置顶，用户看到的正是"第一秒在上面，过一秒被压下去"。现在两条：
  - `tracker::foreign_popup_over(bar)`：从 Z 序顶端向下走（`GetTopWindow(None)` + `GW_HWNDNEXT`，到 bar 为止），**别的进程的、可见、非 cloaked、带 `WS_POPUP`、≥8px、与 bar 矩形相交**的窗口即视为"有人开着菜单"。轮询条件是 `menu_in_mode() || foreign_popup_over(bar)`。
  - `MenuBar::place()` 里若 `foreign_popup_over` 为真则 `SWP_NOZORDER`（**不抢也不放**：topmost 的菜单本来就压在 bar 上面，重新置顶会盖掉它；非 topmost 的菜单靠上面的 `NOTOPMOST` 分支）。别在 place() 里无条件 `HWND_TOPMOST`，那正是这条 bug 的机制。
  - `place()` 只在时钟/状态变化时跑（分钟级），所以它只是兜底，真正起作用的是那条 200ms 轮询。
- **应用枚举**：`shell:AppsFolder` 是唯一主源（含本地化名），不要再扫开始菜单的物理 `.lnk`；注册表 `Uninstall` 只兜底。
- **Launchpad**：`launchpad.json` 存 `folders`/`seeded`/`order`（不存 index）。切页只改 `slide.target` + 圆点 + 命中，**绝不 `layout_grid()`**（246 图块 × COM 调用会卡）。改文件夹结构走 `current_slots()` → `repair_slots()` → `adopt_slots()`，新文件夹用 `fresh_folder_name()` 去重。编辑模式入口：右键图标第一行「排列图标」/右键空白/长按 430ms。
- **全屏游戏指针错位（已定案，用户说"先放着"，别删兜底）**：用户 CS2 跑 1280×960 + NVIDIA 全屏拉伸，Alt+Tab 回来后窗口被放大到 1920×1080 但内部仍按 1280 换算 → 偏左 1/3。修法：先 `resize_window()`（异步 + 读回校验，8×90ms），改得动才 `tracker::set_display_mode(w,h)`，失败全还原；目标取 `App::game_mode`，无记录退回 `bounce_display_mode()`；触发在 `away` 置后再回前台且非最小化，独立线程 sleep 450ms 复查。**修复绝不能挂 UI 定时器**（`FULLSCREEN_TIMER` 会被同函数末尾 3s 轮询覆盖）。
- **`game_window()` 必须排除带窗框的窗口**（2026-12-03 修，整屏闪黑的真因）：判据只有"resting_rect 的宽高等于某个显示模式"，Photoshop 在 1920 屏上还原成 1920×1080 再拖到 (361,137)，宽高正好匹配 → 被当成游戏 → 每次回前台都跑一轮 `bounce_display_mode()`（切到 1366×768 再切回来），**每次切模式整屏黑两下**。现在加 `tracker::has_window_frame()`：`WS_CAPTION|WS_THICKFRAME` 都在的普通应用窗口一律不算游戏（PS style `0x97cf0000`，实测命中）。真全屏游戏无这两个位，CS2 不受影响。证据：`%LOCALAPPDATA%\Winova\fullscreen.log` 里 `reparando` → `cambio de modo (1366,768)` → `modo devuelto`。
- **全屏让位范围**：只在前台是游戏且非最小化时隐藏 Dock/菜单栏；最小化或 Alt+Tab 到桌面必须显示。
- **小组件**：已实现（时钟/系统占用/音乐/天气等，`apps/dock/src/widgets/`），不是"未开工"；参考稿 `G:/Coding/tmp/wx-ref/widgets/winova-widgets.html`，时钟盘 `#D8412F` 时针、系统占用粗同心环、天气用 Open-Meteo（和风可选，凭据 `%APPDATA%\Winova\qweather.json`）。动效走 DComp Animation，静止 CPU 0。改视觉前先给用户候选图。

### 5.3 性能口径

- 验收看 `SendMessageTimeout(WM_NULL)` 的 **p99**，不看 CPU（曾出现 CPU 1.4% 但 p99 271ms）。
- 已修五个根因：GetPixel 读屏、display_sizes 枚举、菜单栏整树重建、全进程快照、sync 重复全量。运行期 p99 约 0.65ms。
- 阻塞型 API 在 UI 线程上是死刑；缓存或换批量接口。UI 线程不做 IO/缩略图解码。

### 5.4 主题

- `crates/muelle-ui/src/theme.rs`：
  - `Palette::dark/light`：dock、菜单栏等浮层用（中灰半透明）。
  - `Palette::deep`：内容窗口的旧近黑材质。
  - **`Palette::window_light` / `window_dark` + `Theme::window_for(Appearance, accent)`**：2026-12-03 为 fileman 新增的窗口材质；`Theme::window(accent)` = 深色默认。
- fileman 用 `muelle_shell::darkmode::is_dark()` 决定明暗，可由 `WINOVA_FILEMAN_DARK` 覆盖。

### 5.5 自家窗口类与消息钩子（开发验证用）

| 类名 | 消息 | 作用 |
|---|---|---|
| `WinovaWindow` | `0x8009`（WM_APP+9） | 打开 Launchpad |
| `WinovaLaunchpad` | `0x802A`（WM_APP+42） | 关闭 Launchpad |
| `WinovaHud` | `0x8033`（WM_APP+51） | 读当前音量并显示 HUD |
| `WinovaHud` | `0x8034`（WM_APP+52） | 媒体变更通知 |
| `WinovaWindow` | `0x800E`（WM_APP+14，`OPEN_SEARCH`） | 打开/切换搜索面板 |
| `MuelleFileman` | — | 文件管理器（2026-12-03 改版后的窗口类） |

- 鼠标坐标在 `lParam`：`PostMessageW(hwnd, msg, 0, MAKELPARAM(x, y))`；写反会点 (0,0)。
- 菜单栏模拟点击会触发 `TrackMouseEvent`，真实指针不在栏上会立刻关面板（HANDOFF §10.8）。
- **同线程的 `ReleaseCapture` 会打断别人的 capture（2026-12-05 15:12 修）**：小组件图库（`WinovaWidgetGallery`）在桌面右键菜单的命令里打开，窗口一显示就 `SetCapture`，紧接着菜单关闭时 `menu.rs` 的 `ReleaseCapture()` 把 capture 收走 ⇒ 图库收到 `WM_CAPTURECHANGED` 当场把自己关掉，表现是"面板一闪就没"。修法：capture 改由 `PostMessageW(WM_APP+81)` 排到消息队列之后再取（那时菜单已经关完），`WM_CAPTURECHANGED`/`WM_KILLFOCUS` 只有在取到 capture 160ms（`ARM_GRACE`）之后才算"用户走开了"。新写的弹出面板都按这个来，别在命令处理里直接 `SetCapture`。
- 其他类：`WinovaMenuBar`、`WinovaControlCenter`、`WinovaSearch`、`WinovaNetwork`、`WinovaNotifications`、`WinovaMenu`、`WinovaDesktop`、`WinovaDesktopHit`、`WinovaTopScrim`、`WinovaWidget`、`WinovaFlight`。

### 5.6 文件管理器内部（current，2026-12-03 22:05）

- 模块：`main.rs`（窗口、输入、操作、IFEO 分流、单实例 `WM_COPYDATA`） / `layout.rs`（几何、分栏） / `model.rs` / `view.rs`（绘制、`LABEL_LIFT=1.5`） / `com_host.rs` / `memory.rs`（空间记忆） / `watch.rs`（目录监视） / `quicklook.rs`（快速预览分层浮层）。回收站能力在 `crates/muelle-shell/src/recycle_bin.rs`，不在本 crate。
- 单 HWND + DComp visual；主窗口玻璃 = `WS_EX_NOREDIRECTIONBITMAP` + `DWMWA_USE_HOSTBACKDROPBRUSH` + host backdrop sprite。独立浮层必须用 `UpdateLayeredWindow`（DComp 在浮层首帧不上屏，实测纯白）。
- 帧按需绘制：状态改变置 `dirty`；滚动有滑行；空闲不画。
- 支持：tab、前进/后退/上一级、搜索过滤（无结果走全盘索引兜底）、名称/日期/大小排序、列表/网格/**分栏**、检查器、右键菜单（含第三方扩展）、重命名、复制/剪切/粘贴、新建、删除确认、拖入拖出、`--select` 高亮、回收站（`Start::Recycle`）、空格快速预览（缩放动画、受 Winova `reduceMotion` 控制）、目录实时刷新。
- 缩略图在工作线程解码，经 `WM_APP_THUMB` 回 UI 线程。目录句柄归 worker 独占，UI 线程只 `CancelSynchronousIo`——别的关法会死锁（见 §7.2）。
- **分栏视图的父列是派生的，不是累积的**（2026-12-06 重构，详见 §0.0.G）：`columns` 每次 `prepare()` 从 `directory.parent()` 重新推出来，`levels_for` 只用来避开"点一下就读三遍磁盘"。它不再是谁 push 进去的状态，也不进 `Tab`。改动时守住两条：`columns[0]` 就是最左可见列（绘制与 `column_at` 的索引必须一致），`focus` 只属于最后一列（直接父级）。

---

### 5.7 媒体卡（HUD + 小组件）现在只认真正的播放器

- 数据只有一条链：`apps/dock/src/media.rs::Watch`（MTA 工作线程读 GSMTC）→ `HUD`/音乐小组件。**先信系统会话，没有会话才走兜底**（`fallback_track`）。
- **兜底曾经把任何"有音频会话 + 有窗口标题"的程序当成播放器**：PS 存盘时叮一声、OBS 一直在监听桌面音频，都变成了带上一首/播放/下一首的音乐卡（2026-12-04 21:40 用户报 PS 那张）。GSMTC 永远不会产出"正在存储 99%"这种歌手名 —— 看到这种文字就是走了兜底。
- 现在两道闸：① `PLAYERS` 白名单（exe 名小写）+ ② `FALLBACK_SUSTAIN = 2s`（该进程的音频会话必须连续活跃 2 秒才算在播，一次性提示音过不了）。**新播放器不显示卡片就往 `PLAYERS` 加一行**，别去放宽"有音频会话就算"。
- 兜底卡片的 `generation = FALLBACK_GENERATION`，按钮走 `launcher::media_*` 发媒体键（它没有会话可以命令）。`art` 恒为 0 → 灰色音符占位。

---

### 5.8 文件视图共享（`crates/muelle-files-view`，2026-12-05 定案）

**决定：抽共享规则，不合并进程。** 桌面留在 `winova.exe`，浏览窗口留在 `winova-fileman.exe`。理由不是洁癖：`winova-fileman.exe` 是 IFEO 里 explorer 的重定向目标，全世界 `start .`／`SHOpenFolderAndSelectItems`／安装器的"打开文件位置"都落在这个进程上；把桌面搬进去，等于让最容易被外部触发的组件决定桌面能不能活。`AGENTS.md` §2.5 记的是范围，这条记实现。

- 放进去的：`Cell`（列/行）、`Metrics`（`cell_w/cell_h/origin`，`rows/rect/at/hit/band_hits`）、`auto`（`Dir::Column` 桌面列优先、`Dir::Row` 窗口行优先）、`order`（视觉顺序，带 `i` 兜底保证全序）、`assign`（保存的格优先，越界或撞车就重排）、`nearest_free`（切比雪夫环，拖放落点）、`band_rect`/`click_selection`（框选与 Ctrl/Shift 语义）、`valid_rename`（Windows 名称规则）。
- **不放进去的**：滚动与选择集合（`muelle-ui::Scroll`/`Selection` 已经有了，第三份就是第三个 bug）、绘制、任何 `windows` 依赖（crate 不依赖系统，才能在没有桌面的机器上跑测试）。
- 现在谁在用：`apps/dock/src/desktop_shell.rs` 的公开 API 一个没改，函数体改成一行委托（`GRID` 常量只存桌面自己的 96×104 / 原点 6）。`apps/fileman` 用 `valid_rename`——**它原本完全没有校验**，输入 `a:b` 会把名字直接交给 `fs::rename` 再把系统报错贴到状态栏。
- **`fileman` 的网格不迁移**：那是"定列数、按索引算格、行优先"的密集网格，`muelle-ui::Grid` 已经覆盖；`muelle-files-view` 管的是"稀疏、带保存位置、要算最近空格"的放置。两者是不同的题，硬合会得到一堆 `if is_desktop`。这条是我 12-05 之前的收益估计错了：重复面比我说的小，实测只有放置和命名规则两块。
- 迁移顺序：① **不做**。`apps/dock/src/widgets/mod.rs` 的 `nearest_free` 是曼哈顿 + `span` + 有列上界，crate 的是切比雪夫环 + 无 `span` + 无上界；合并只能二选一，还会挪动所有卡片与图标的落点。2026-12-05 用户拍板"不统一"，两处函数各加了注释写明差异是有意的。② `fileman` 拖入/拖出与桌面共用 `nearest_free` 落点；③ 框选在 `fileman` 里落地（它现在没有框选，是缺功能不是重复）。
- 测试：`crates/muelle-files-view` 15 passed；`winova` 116（原 127，11 个纯几何测试跟着代码搬走）；`muelle-shell` 110；`winova-fileman` 9。

---

### 5.9 排版阶梯（`crates/muelle-ui/src/type_scale.rs`，2026-12-05）

**问题**：`apps/dock` 107 处字号调用点、21 个不同值（9.5–46）。同一个语义不同值——"应用图标名"桌面 13.0、Launchpad 12.5；面板标题 15.0/16.0 混用。表在 `docs/type-scale.html`（含 1:1 样张与逐面板映射），用户 12-05 拍板。

- 7 档：`MICRO 10.5 / CAPTION 11.0 / LABEL 12.5 / BODY 13.5 / STRONG 14.5 / TITLE 16.0 / NUMBER 19.0`；`CAPTION`/`BODY` 与 `muelle_ui::TypeScale::system()` 相等，单测 `the_shared_rungs_match_the_theme` 钉住。另有 4 个 `HERO_*`（22/26/38/46，Launchpad 边缘提示与搜索预览大字），是显示尺寸不是档位。
- 只有 3 处改了 ≥1 px：控制中心媒体副行 9.5→10.5、搜索输入框 20→19（与菜单栏用量百分比同档，光标宽度读同一常量）、Launchpad 页标题 15→16。其余全是 ≤0.6 px 的亚像素位移。
- 同名常量改成引档位：`desktop_shell::LABEL_FONT = BODY`（13.5）、`launchpad::LABEL_FONT = LABEL`（12.5，**受 96 px 图标格宽度限制，是有意例外**）、`menu::FONT = STRONG`、`menu_settings::{TITLE,LABEL,HINT}_SIZE`。`menu_settings` 的分组标题原本是 `HINT_SIZE + 0.4`（11.6+0.4=12.0），改 `12.5`。
- **12-05 二次搬移**：阶梯原来在 `apps/dock/src/type_scale.rs`，寻访要接同一套数字时只能复制，等于把问题重现一遍。现在实体在 `crates/muelle-ui/src/type_scale.rs`，`apps/dock/src/type_scale.rs` 只剩一行 `pub use muelle_ui::type_scale::*;`（dock 里 100 多处 `crate::type_scale::X` 不用改）。
- 寻访已接：`quicklook` 的 14.0/13.0/12.5 改成 `STRONG`/`BODY`×2/`LABEL`。`view.rs` 仍用自己的 11.5/12.0/12.5/13.0（列表与侧栏的行内排版，未在用户点名的三处里），要统一得单独说。
- 不进阶梯：小组件（卡边长 × 0.045–0.094，可缩放）、图标字形 15 px（`glyph_brush`，图形不是排版）。
- 新面板必须取档位，不许写字面量。

### 5.10 小组件画廊拖不出卡片（2026-12-05）

**现象**：用户"选择面板只能点，拖不出来"。
**真因不是拖拽坏了**：卡片已在桌面时，`gallery_drag` 走 `host.add` → `Ok(None)`（一种卡只有一张）→ 整段返回、`close()` 都不调，手势完全静默。而点一下会 `close()`，看起来"点了有用"。截图里 5 张卡有 4 张是淡的（= 已在桌面），所以他每次都撞这条路径。
- 第一次修（当天早先）只是让"淡卡也能拾起"，**仍然在按下 4 px 时就建卡**：用户第二次反馈"我拖前一秒桌面就创建了，我要拖到目标位置再创建"。
- **现在的流程**：按下 → 移动超过 `DRAG_SLOP` → `carry()` 造一张**跟随指针的 96 px 缩略卡**（独立 `WS_EX_LAYERED|NOACTIVATE` 窗口 `WinovaWidgetGhost`，`Layered::present` 一次交付像素与位置，之后只 `SetWindowPos` 移动）→ 面板**继续持有 capture**，不把按压交给任何桌面窗口 → 抬起时 `drop_card()` 才建卡（或把已有的那张挪过去）。落在面板自己身上 = 放弃，什么都不建。
- 关键点：捕获权不转移。之前把手势交给刚创建出来的 widget 窗口，等于把命交给一个还没收到过任何消息的窗口；`close()` 一销毁面板，后续行为就没人负责了。
- 坐标改读消息 lParam（`ClientToScreen` 转屏幕），不再用 `GetCursorPos`——两者在指针被挪动时会不一致，只有消息是窗口正在回答的那次按压。
- `close()` 现在会 `DestroyWindow`：`Layered` 只拥有位图不拥有窗口，原来每开一次面板就留一个隐藏的 `WinovaWidgetGallery`；ghost 同样要销毁。
- 探针：`WINOVA_GALLERY_PROBE=drag<N>`（N=0..4 选卡）或 `hold<N>`（拖住 9 秒，够截一张悬停图）。必须**按类名 `WinovaWidgetGallery` 找窗口再 PostMessage**——画廊状态是线程局部，探针线程读不到 UI 线程那份。
- 实测：`drag2` → `carry calendar` + `drop calendar -> Some(Ok(()))`，`widgets.json` 多出 `calendar [1,3]`（探针落点）；`hold3` 截图里能看见音乐卡悬在面板右侧。探针建出来的卡事后删掉。

### 5.11 框选（`winova-fileman`，2026-12-05）

空缺功能，不是重复实现。`muelle-files-view` 早就有 `band_rect`/`band_hits`（交集语义 + 反向归一化，带单测），只是没人调。

- `App`：`band: Option<((f32,f32),(f32,f32))>` + `band_base: Vec<usize>`。按在空白处（`Hover::None` 且落在内容区）→ 记起点、`SetCapture`、**先清空选择**（单击仍读作"清空"）。移动 → `band_rect` 归一化 → `band_indices`（`View::List|Column` 用 `row_rect`，`View::Grid` 用 `cell_rect`，矩形相交=命中）→ `Selection::replace(base ∪ hits)`。抬起 → 清 `band`、释放捕获。
- `muelle_ui::Selection::replace` 是新加的：橡皮筋每帧重算，必须**替换**而不是合并，否则往回缩会留下扫过的行。
- Ctrl 起手 = 加选（`band_base` 保留原选择）。
- 绘制：`view::paint_band`，accent 28/255 填充 + 170/255 一像素描边，画在内容 clip 内（`paint_inspector` 之前），不会漫到侧栏和标题栏。
- 未实测：真人手感（红线禁止模拟鼠标）。几何与 `band_rect` 语义走 crate 单测。

### 5.12 动效 token 收尾（2026-12-05）

`muelle_core::motion::duration` 原来是三个**凭空写的**值（`FAST 0.12 / BASE 0.20 / SLOW 0.26`），全仓零引用；真实存在的三处定时过渡各自写死。改成如实描述：

| token | 值 | 用在哪 |
|---|---|---|
| `OPEN` | 0.20 | `multi_window_view::OPEN_SECONDS`（窗口列表升起） |
| `FLIGHT` | 0.35 | `flight::DURATION_SECONDS`（预览漏斗，跨屏飞行） |
| `MORPH` | 0.46 | `control_center` 的 goo sheet（Wi-Fi 胶囊长成面板，圆角中段过冲到 46） |

"绘制配方统一"这条**前提不成立**，如实记录：5 个面板并不共用一套绘制——控制中心/通知/网络是 DComp 视觉树（圆角与描边走 `CompositionRoundedRectangle`），搜索面板是分层 D2D，桌面菜单是 D2D 且**已经有**共享配方 `menu::cast_shadow`（`menu_settings` 也在用）。半径 8（菜单）/11（上下文菜单）/13（HUD）/20（sheet）是 `theme.rs` 里写明的不该合并的差异。本轮只做了一处真重复：`menu_settings::SHADOW_DROP`（1.5）改引 `menu::SHADOW_DROP`。

### 5.13 寻访的玻璃与行距（2026-12-05）

用户截图指出两处："右上角没模糊"、"下面路径栏也没模糊"、"选择态全部挤到一起"。

- **玻璃**：模糊一直在（`DWMWA_USE_HOSTBACKDROPBRUSH` + 合成树里一张 `CreateHostBackdropBrush` 的 frost sprite 垫在像素下面），但 `window_light.surface_translucent` 是 alpha 163 的近白洗色 —— 64% 的白盖在明亮壁纸上**与纯色漆没有区别**，所以看着是"没模糊"。降到 **128**（`crates/muelle-ui/src/theme.rs`），一半透明，壁纸的颜色才真的落在表面上。深浅两套用同一个数字，暗色那套仍按原注释留 232（暗色栏必须压住亮壁纸）。
  - 判据：同一块矩形，窗口内像素 ≈ `0.5×洗色 + 0.5×桌面`。实测顶部条 (227,227,229) vs 预测 (227,227,228)，路径栏 (134,134,135) vs (134,135,136)。
- **右上角的缝（同一天第二次）**：用户"右上角有条缝，虽然好像已经有模糊了"。缝只在标题条那 44 px 高里，从 x = 窗口右边 −16 一直贴到边框，颜色是死板的 (163,163,163)，左边紧邻是 187→184 的渐变。
  - 真因：`frost`（`CreateHostBackdropBrush` 那张 sprite）**建窗口时定过尺寸就再没改**，而当时客户区还是 `WM_NCCALCSIZE` 之前的矩形（窄 16 px）。`visual`、`root`、canvas 都由 `sync_size` 跟着窗口 resize，只有 frost 没有 —— 于是洗色铺到了右边，模糊停在 16 px 前，最后一条是"洗色盖在生壁纸上"，硬边。
  - 修：`App.frost` 存下来，`sync_size` 里和 `visual`/`root` 一起 `SetSize`。实测右边缘从 178→175 连续过渡到边框，无断点。
- **行距**：列表 `ROW = 34`，选中块原来整行铺满 → 连续选中时相邻块边缘相接，一整条灰杠，行与行之间读不出缝。`SELECT_INSET = 3.0`（`view.rs`）把选中块上下各收 3 px，块高 28、缝 6。悬停块同一处理。

## 6. 功能状态（按证据分级）

| 模块 | 状态 | 说明 |
|---|---|---|
| Dock / 顶部菜单栏 / 桌面 / Launchpad / 控制中心 / HUD / 网络面板 / 通知面板 / 搜索面板 / 小组件 | **已实现，日常在用** | 多轮用户手测确认 Z 序、快捷键、搜索输入框等；仍有零散"待手测"项，见 §6.1 |
| 托盘宿主 | **协议已验证** | 2026-11-25 杀 explorer 后图标全部重现；点击/右键转发仍需实测 |
| Alt+Tab | **跟随系统切换器** | 不自绘切换器；dock 监听系统 Alt+Tab 窗口并联动放大选中图标。Win11 的选中项不对外暴露，只能跟随 |
| 文件索引 `winova-index` | **实现完成，服务安装待验证** | 命名管道 `\\.\pipe\winova-index`，USN 增量 + 快照；提权安装 SYSTEM 计划任务与全盘扫描属于待办（见 2026-11-28 快照） |
| 文件管理器 `winova-fileman` | **改版完成，未提交** | 新 Finder 化 UI 已编 release 并截图验证；真鼠标 hover 节奏、用户壁纸下观感待手测 |
| 第三方 reveal 高亮 | **用户已确认修好** | `--select` 两边都认 + 单实例 `WM_COPYDATA`；用户 22:00 前明确说"高亮修好了" |
| 回收站（自研） | **还原/永久删除实测过，仍有小问题待用户描述** | 直接读 `X:\$Recycle.Bin\<SID>\$I/$R`；清空按钮未测（会清用户真实数据）。用户说"好像有点小问题，待会儿跟你说" |
| 启动台应用刷新 | **代码完成，扫描层已验证** | `SHChangeNotify` + 60s 兜底 + 卸载残留过滤；244 条扫描无 ZCode，**未让用户在启动台肉眼确认** |
| `SHOpenFolderAndSelectItems` | **已打通，WorkBuddy 已复验** | `S_OK` 31–297ms，路径正确；message-only 修复需 WorkBuddy 重启后生效 |
| 设置窗口（Tauri） | 已实现，视觉未验收 | 需点菜单"Winova 设置…"，无消息入口 |
| 通知中心（P4） | 有面板，能力受限 | `UserNotificationListener` 需要打包身份/capability，裸 exe 拿不到别的应用通知；现状见 `notification_panel.rs` |
| 真正切 `Winlogon\Shell`（P6） | **未做** | 当前是并存模式；切之前必须 P1–P5 全绿 |

### 6.1 明确的"未验证"清单（不要当成已完成）

- 真鼠标下的飞行动画观感、"窗口叠一层"是否彻底消失、菜单 hover/子菜单是否还闪。
- 设置窗口视觉；关闭透明效果 + 125%/150% DPI 的表现；真实 Ctrl+V（探针伪造不了修饰键）。
- IFEO 钩子/无 explorer 的长期稳定性；无 explorer 内存对比；真切 `Winlogon\Shell`。
- 托盘图标的点击/右键转发。
- 索引服务的提权安装、三卷全量扫描结果。
- 新 fileman 的 hover 动画节奏、真实壁纸下的玻璃观感。
- 回收站「有点小问题」——用户还没说是什么；清空按钮也没测（会清真实数据，需专门授权）。
- 启动台里 ZCode 是否真的肉眼消失（只验证了扫描结果，没截图）。
- 换 WorkBuddy 账号后：新账号是否继承同样的运行环境/权限（IFEO、HKCU 注册、guard 都在 HKCU/HKLM，理论无关账号，但没实测）。

---

## 7. 当天工作（未提交）详细交接

### 7.1 shellhost：`SHOpenFolderAndSelectItems` 打通

**问题**：没有 explorer 时，Chromium/WorkBuddy 的"在文件夹中显示"、Tauri 的 `reveal_item_in_dir` 走 `SHOpenFolderAndSelectItems`，20 秒后 `E_ABORT`。

**结论（别再走死路）**：
- 不是改文件关联/verb/DelegateExecute；不是 `explorer.exe /factory,{682159d9}`；不是 `IShellWindows::RegisterPending`。
- 真正链路：`IShellWindows::FindWindowSW(SWC_DESKTOP)` → QI **`IWebBrowserApp` `{0002DF05-0000-0000-C000-000000000046}`** → `IWebBrowser::Document()` 返回自身 → `QueryService(任意 service ID, IShellView)` 返回 Browser → `IShellView::SelectItem(pidl, 0x1D)`。
- 文件夹上下文来自 `FindWindowSW` 的 **`location` VARIANT**：`VT_ARRAY|VT_UI1` 的绝对文件夹 PIDL（也支持 `VT_BSTR`）；`SelectItem` 收到的是相对该文件夹的单段子 PIDL。
- 路径解析：`apps/shellhost/src/shellwindows.rs` 的 `location_path()` 存 `FOLDER_PATH`，`resolve_item()` 把子 PIDL 末段拼到文件夹上；不存在则返回文件夹本身；旧的硬编码根目录 heuristic 已删。
- `hidden_window()` 改成 **message-only**（父窗口 `HWND_MESSAGE`，0×0，`STATIC`，标题仍叫 "Shell Browser"），因为 shell32 会自己 `ShowWindow`，普通隐藏窗口会弹出方框。
- `apps/shellhost/src/lib.rs` 的 `open()` spawn fileman 时 `.stdin/.stdout/.stderr(Stdio::null())`，避免挂住调用方管道。

**证据**：`%LOCALAPPDATA%\Winova\shellwindows.log` 记录 `location path="G:\CodeProject\Web"`、`SelectItem path="G:\CodeProject\Web\Blog"`、fileman argv 正确；三组探针 `S_OK`（218/250/297ms）；真实 WorkBuddy 用户确认"没问题了"（01:43）。

**未完成**：WorkBuddy 还没确认重启到 message-only 版 DLL；`.bak8` 被映射锁定，重启后可删。

### 7.2 寻访（原 fileman）：访达化改版 + 重构（2026-12-03 下午）

**命名定「寻访」**（访达同构：寻 + 访），不是"访达"。三处文案：`strings.rs` 的 `file_manager`（中/英/西都是 Xunfang）、`apps/fileman/src/main.rs` 窗口标题、`file_manager.rs` 的两条错误。窗口标题是 `w!("寻访")`。

**dock 图标分离**：`file_manager.rs` 现在有两个常量——`ARTWORK`（`sample/file-manager.png`，青色文件夹，供桌面文件夹和 dock 的**文件夹**语义用）和 `APP_ARTWORK`（`sample/winova-dock.png`，蓝底白纸，是 dock 上寻访**自己的** tile）。`icon()` → 文件夹，`app_icon()` → dock tile，`app.rs::prepare_assets` 里 `DOCK_ID` 分支用后者。**硬编码的 Windows 资源管理器已删**：`roster_from()` 不再 `insert(0, explorer)`，并且 `retain` 掉旧 `config.json` 里残留的 explorer id。

**分栏视图（`View::Column`，默认）**：
- `layout.rs`：`COLUMN_W=208`、`COLUMN_TOP=BODY+4`、`column_rect/column_row_rect/column_at`；`column_rect` **宽度固定 208**（不要拉伸——拉伸后在视觉上不像分栏）；`row_at` 必须同时接受 `List | Column`，否则列里点不中任何行。
- `view.rs`：`paint_columns` 只画父列，`paint` 的 `View::Column` 分支是 `paint_columns() + paint_rows()`（只调前者会得到一片空白）。列视图下 `paint_rows` 跳过日期/大小/类型三列，名称占满列宽。
- `main.rs`：`columns: Vec<ColumnView>`（path/entries/focus），`navigate()` push 当前列、`up()` pop、`enter_column()` 点父列重进、`go()` 清栈；键盘 ←/→ 对应 pop/进入。

**空间记忆（`memory.rs`）**：`%LOCALAPPDATA%\Winova\xunfang-places.txt`，每行 `路径\t视图\t排序\t升序\t偏移`。`load()` 进目录前先 `remember_place()` 存旧目录，再读新目录的 place 恢复 view/sort/ascending，`reload()` 之后 `jump_to(offset)`；`WM_DESTROY` 落盘。

**空格快速预览（`quicklook.rs`，类 `WinovaQuickLook`）**：独立顶层窗口，能超出浏览器窗口。**必须走 `UpdateLayeredWindow`，不能用 DComp**——DComp 的 composition surface 在窗口首次合成前不上屏，实测四次全是纯白（加 `DwmFlush`、`SWP_FRAMECHANGED`、显示后重绘都无效）。图片走 `icons::load_thumbnail(720)`，文本读前 16KB，其他显示类型/大小。窗口 `WS_EX_LAYERED|TOOLWINDOW|TOPMOST|NOACTIVATE`，不抢焦点；空格/Esc/失活关闭，`follow()` 只在 anchor 真正变化时重绘。

**实时刷新（`watch.rs`）**：`ReadDirectoryChangesW` + 线程，变化 `PostMessage(kWatchChanged=WM_APP+62)`，窗口侧 `SetTimer` 320ms 节流后 `reload()`。目录切换时在 `load()` 里重建。句柄以 usize 传进线程（HANDLE 不是 Send）。

> **别再用 CloseHandle 结束 watch 线程（2026-12-03 晚，咬过一次）**：`ReadDirectoryChangesW` 是同步调用，worker 阻塞在里面时，UI 线程 `drop` 里 `CloseHandle` **不会取消读，而是等这次读完成**——读要等一次可能永不发生的变更，于是整个窗口冻结（CPU 0%、`IsHungAppWindow` 为真、`SendMessageTimeout` 超时）。表现是"分栏点开文件夹就卡死/极慢/未响应"。正解：句柄归 worker 所有、由 worker 自己关；`Watch::drop` 只置 stop 并 `CancelSynchronousIo(worker.as_raw_handle())`（`Win32::System::IO::CancelSynchronousIo`），不 join、不 CloseHandle。修复后实测导航 2ms、返回 8–14ms、60 轮进出目录后仍 1ms 响应。

**主窗口玻璃（2026-12-03 晚，第二次咬）**：`SetWindowCompositionAttribute` 的 acrylic 在 Win11 上会返回成功却什么都不画；`DWMWA_SYSTEMBACKDROP_TYPE=TRANSIENTWINDOW` 对**用 DirectComposition 画内容**的窗口同样看不到（实测侧栏仍是 (251,252,253)，壁纸的粉一点没进来）。能用的是 dock 那套：窗口加 `WS_EX_NOREDIRECTIONBITMAP`（没有它 DWM 不给 host backdrop）＋ 建 target 之前 `DWMWA_USE_HOSTBACKDROPBRUSH=TRUE` ＋ 在合成树里放一个 `CreateHostBackdropBrush` 的 sprite 垫在画布下面。`App.root` 是那个 container，resize 时和 `visual` 一起 SetSize。内容卡保持不透明（访达也如此），所以玻璃只在侧栏/标题/工具条/路径栏可见。

**文字错位（用户报）**：DirectWrite 的 `PARAGRAPH_ALIGNMENT_CENTER` 居中按行盒算，12.5 px 的字实际落在图标中线下方约 1.5 px。`view.rs` 的 `LABEL_LIFT=1.5` 把行内文字框上移（列表与分栏父列都用了）。另外分栏视图下 `layout.notice()` 原来居中于整个内容区，空目录提示会飘到最后一列右边，现在按 `column_rect(最后一列)` 居中。

**预览动画（quicklook.rs）**：空格是 toggle（不是长按）——打开时面板**从选中行的中心放大**（`FLY_SCALE=0.14`）到浏览器窗口正中，再按空格缩小回那一行后销毁。是缩放，不是平移：`Anim{from_center,to_center,from_scale,to_scale}`，260ms ease-out，alpha 与位置同曲线。**帧率**：`SetTimer` 会被 15.6ms 的系统 tick 卡住（实测只有 18 帧/250ms），改成**自驱动 `PostMessage(FLY_TICK)` + `Sleep(1)`**（配 `timeBeginPeriod(1)`，计数配对）后实测 45 帧/250ms ≈ 180fps，动画期间单核约 68%。窗口在整段飞行里保持 660×520（`Look.scratch` 为透明画布、缩放帧居中贴入），每帧重设 layered window 尺寸会重建 DWM 表面，是原来另一个隐藏开销。**受 Winova 自己的「减弱动态效果」控制**：`motion_enabled()` 读 `%APPDATA%\Winova\config.json` 的 `reduceMotion`（**camelCase**！`Config` 有 `rename_all="camelCase"`，写 `reduce_motion` 会被静默忽略），置真时直接出现/消失、无动画。**别给分层窗口加 `CS_DROPSHADOW`**：`UpdateLayeredWindow` 下会留下直角阴影残影（实测面板右侧出现 L 形灰线）。

**预览玻璃**：分层窗口拿不到 DWM backdrop，所以 `capture()` 在面板首次 present 之前抓中心区域的屏幕 → 4× 降采样 → 两趟 box blur → 放大 → 圆角 alpha 预乘；再叠 tint（浅色 236,239,246,205）+ `palette.border` 边框 + 顶部亮边。**tint 不能再淡**：面板落在白色内容卡上，247 的那种白在截图里完全看不出有一块面板。**注意**：面板居中在被白卡片铺满的内容区上，磨砂底自然还是白的，玻璃只在深色主题或面板覆盖列表/侧栏时才看得出来——这是背景问题，不是 capture 失效。

**第三方 reveal 高亮（2026-12-03 晚）**：`SHOpenFolderAndSelectItems` 的链路本身是通的（`shellwindows.log` 里 `SelectItem path=` 已经解析出完整路径），坏在最后一步——`shellhost` 传给寻访的是 `--select`，而 `classify()` 只认 `/select,` 和 `/select`，于是参数被丢掉，窗口打开父目录却没选中任何东西。现在两边都认（`--select` 加进 `classify`，见 `the_shell_hosts_own_select_flag_is_read_too` 测试）。**同时补了单实例**：寻访以前每次启动都新开窗口，从下载器点十次"在文件夹中显示"就是十个窗口。现在 `activate_existing()` 在 `FindWindowW("MuelleFileman")` 命中时用 `WM_COPYDATA`（`dwData=0x5756`，负载 `path
name`）把请求交给已有窗口，再 `SetForegroundWindow`；`proc` 收到后 `open_external()` 导航并选中。**注意 `COPYDATASTRUCT` 是本地声明的**，跟 crate 里的字段名无关，只有布局有意义。

**回收站（`crates/muelle-shell/src/recycle_bin.rs` + 寻访的 `Start::Recycle`）**：Explorer 一走，`ShellExecute("::{645FF040-…}")` 就没有宿主，双击回收站什么都不发生。自研做法是**直接读卷上的 `$Recycle.Bin\<SID>\`**，不走 `IShellFolder`：每个条目是 `$I…`（记录：版本、大小、FILETIME、原路径）+ `$R…`（内容）。解析要点：版本 2（Win10 1903+）在 24 字节之后先放 4 字节字符数再放 UTF-16；版本 1 是固定 520 字节路径。**只列有 `$R` 的成对记录**——本机实测 271 条记录里 270 条是内容已被清理的空壳，列出来就是一堆点不动的行（Explorer 也不显示它们）。用户 SID 走 `OpenProcessToken + GetTokenInformation(TokenUser) + ConvertSidToStringSidW`（后者在 `Win32::Security::Authorization`，需要单独开 feature）。还原 = `create_dir_all(parent)` + 改名回原位（重名自动 `name (1).ext`）+ 删 `$I`；永久删除 = 删 `$R` + 删 `$I`。寻访里用 `directory == PARSING_NAME` 作为"在回收站"的判据（`is_bin()`），`reload()` 分叉、`layout()` 强制回 `View::List`（回收站没有层级）、列头换成"删除日期/原位置"、`Entry.origin` 只在回收站有值、watch 换成 `BinWatch`（`SHChangeNotifyRegister`，因为回收站跨所有卷）。**进出回收站要清列栈**，否则从回收站退回文件夹会带着一个 `::{CLSID}` 父列。dock 的入口有两处：`shell_work::Open` 与 `desktop_shell::open`（桌面图标双击），都先判 `is_bin` 再交给 `file_manager::open_recycle_bin()`。

**启动台的应用列表（`apps.rs` + `launchpad.rs`）**：`installed_apps()` 有 `static CACHE`，**只在窗口创建时扫过一次**，所以装了什么、卸了什么，启动台永远不会变。修法是三条一起：① `run()` 开头每次打开都 `rebuild_apps()`（缓存命中时只是比较两个 `Vec`，不重扫）；② 启动台窗口上注册 `SHChangeNotify`（`FOLDERID_AppsFolder` + `SHCNE_ASSOCCHANGED|CREATE|DELETE|RENAMEITEM|UPDATEDIR`），安装器一广播就 `apps::refresh_installed_apps()`（后台线程，自带 COM 单元）再 `PostMessage(APPS_REFRESHED)` 重建；③ 兜底：距上次重扫超过 60 秒，打开启动台时也重扫一次（有的安装器什么都不广播）。**注意 `forget_installed_apps()` 现在会重置 `WARMED`**，否则一个进程里 `warm_installed_apps` 只能跑一次，第二次刷新永远不生效。实测冷扫 1.6 秒（shell:AppsFolder 1.06s + 注册表 0.5s），所以扫描全在后台，UI 只读旧缓存。

**ZCode 卸载残留（2026-12-03 22:00，用户报"卸载了启动台还有"）**：上面那套刷新机制只解决"什么时候重扫"，解决不了"shell 自己还列着"。诊断结论：ZCode 已卸载干净——`Get-AppxPackage`、Uninstall 注册表、开始菜单目录、`ActivatableClasses\Package` 全无残留；但 `Get-StartApps` 和 `shell:AppsFolder` 都仍返回 `dev.zcode.app`，是 Windows AppResolver 的残留注册。诊断工具 `crates/muelle-shell/examples/app_item.rs`（本轮新增）打印任意 AppsFolder item 的 5 种 display name 与全部属性：ZCode 的 `System.Link.TargetParsingPath = G:\Coding\ZCode\ZCode.exe`，而该目录已删除。修法在 `packaged_item()`：读 `PKEY_Link_TargetParsingPath`（`Win32_Storage_EnhancedStorage`），把 `.exe` 目标作为 `exe` 供注册表去重，并**当它是绝对路径且已不存在时丢弃条目**。两个坑：① 不能只用 `!Path::exists()`——`{1AC14E77-…}\cmd.exe` 这种 KNOWNFOLDERID 拼法不是真实路径，第一版误杀了 33 个系统工具（命令提示符/放大镜/PowerShell…）；必须加 `is_absolute()` 闸门。② 只认 `.exe` 后缀才算"文件应该存在"的证据，`::{CLSID}` / URL 类条目不受影响。副作用：注册表兜底的重复项 "Visual Studio Community 2022" 被去重掉，保留 AppsFolder 的 "Visual Studio 2022"（属改善）。验证：`cargo test -p muelle-shell -p winova-fileman` = 110 + 9 passed；重扫 244 条、ZCode 命中 0；22:04 release 重建并重启，`apps.json` 22:05 重写后仍无 ZCode。**部署坑**：用 `CARGO_TARGET_DIR=/d/cargo-target` 构建只更新 D 盘，必须 `cp` 回 G 盘 `target/release/` 才是正式程序；第一次重启跑的还是旧 exe，`apps.json` 立刻又写回 ZCode，复制新 exe 后才干净。

**帧探针**：`WINOVA_FRAME_PROBE=1` 时 `draw()` 把 >8ms 的帧写 `%LOCALAPPDATA%\Winova\quicklook.log`。实测 143 行列表 10.5ms、分栏两列均 <8ms，绘制不是瓶颈。

**搜索兜底**：当前目录过滤无结果时，`refilter()` 调 `muelle_shell::index_client::search(query, 60)` 走全盘索引。

**标签**：`Ctrl+T` 新标签、`Ctrl+W` 关标签（拖出成窗口未做）。

**验收**：`cargo test -p winova-fileman` 8 passed，release 重建；分栏双击进入 `.bun` 出现父列+trail 高亮；空格预览显示标题/图标/大小；新建文件后状态栏从 143 → 144 项（`watch.log` 记录 `cambio` → `recargando`）。

**未做**：拖标签成新窗口、画廊视图、彩色标签（原方案里的"缓"）。

### 7.3 fileman：访达化改版（2026-12-03 上午，已被 7.2 覆盖）

**用户原话要求**：参考 macOS 访达重做 UI、深色+浅色、访达用毛玻璃的地方也用、右上角窗控红绿蓝、内容区左上角圆角、指针移到窗控组时像 macOS 一样浮出字形；直接按设计稿开工。

**设计稿**：`docs/design/fileman-finder-light-dark.svg`（同目录 `.png` 成品、`.py` 生成器）。`.py` 只写 SVG（输出名是 `fileman-finder-mockup.svg`），PNG 是从 SVG 用浏览器渲染的成品图。浅/深双窗 + 窗控 hover 小图 + 色板。

**布局常量（`apps/fileman/src/layout.rs`，单位 = 窗口像素）**：

| 常量 | 值 | 含义 |
|---|---|---|
| `TITLE` | 44 | 标题栏/tab 条 |
| `TOOLBAR` | 46 | 全宽工具栏 |
| `BODY` | 90 | 侧栏/内容卡/检查器顶边 |
| `SIDEBAR` | 208 | 侧栏宽，内容卡从这里开始 |
| `HEADER_H` | 27 | 列头 |
| `LIST_Y` | 117 | 列表首行 |
| `GRID_Y` | 100 | 网格起点 |
| `ROW` | 34 | 行高 |
| `STATUS_H` | 32 | 底部路径栏 |
| `ROW_INSET` | 8 | 选中行左右缩进 |
| `ICON` / `ICON_X` / `NAME_X` | 18 / 8 / 32 | 行内图标与名称 |
| `DATE_W` / `SIZE_W` / `TYPE_W` | 124 / 64 / 92 | 右锚定列宽 |
| `INSPECTOR` | 296 | 检查器宽 |

窗口：`WIDTH=1400`、`HEIGHT=860`、初始位置 (120,80)，类名 `MuelleFileman`。内容卡 `card_rect()` 半径 12，只露左上圆角，右侧/底部伸出窗外。

**主题（`crates/muelle-ui/src/theme.rs`）**：

| 角色 | 浅色 | 深色 |
|---|---|---|
| 内容卡 `surface` | `#FFFFFF` | `#15171C` |
| 玻璃洗色 `surface_translucent` | `#FBFCFE` α163 | `#171A20` α232 |
| 主文字 / 次文字 | `#1B1F25` / `#56606B` | `#E9ECF1` / `#A3ACB7` |
| 禁用 / 极弱 | `#737C87` / `#8B939D` | `#87909C` / `#646D78` |
| 发丝线 `separator` | `#E6E9EF` | `#262A32` |
| 边框 `border` | `#D3E1F6` | `#2C3B4F` |
| 选中/按下 `pressed` | `#EAF1FC` | `#1E2836` |
| 强调色 | `#2F6FE0`（fileman 传入） | 同左 |

- 深色玻璃 alpha 从 179 提到 **232**：亮壁纸上 179 实测侧栏 (92,94,98) 发灰；232 后 (44,47,52)，接近设计稿。
- 侧栏/标题栏/工具栏/路径栏走 `SetWindowCompositionAttribute` 的 acrylic + DWM 模糊（单层），内容卡不透明；`apply_glass(hwnd, dark)` 的清漆色：深 `0x8A201A17`、浅 `0xB8FEFCFB`。

**交互细节**：
- 窗控：`caption(0..2)` 是 22×22 命中块，26px 间距，颜色红 `#FF5F57` ×、绿 `#28C840` +、蓝 `#0A84FF` −；`Hover::Caption(_)` 时**三个点同时**出 8px 字形（macOS 行为）。
- 标题栏：132px tab（step 140）、活动 tab 浅色 `#EDF2F9` / 深色 `#20252D`、accent 圆点、关闭 ×、末尾 "+"。
- 工具栏：后退/前进、当前 tab 名、搜索框、排序、"…"（新建与更多操作）、属性（检查器开关）、两档视图切换。
- 侧栏：个人收藏（首页/下载/文档/图片/音乐）→ 设备（盘符 + 2px 占用条）→ 回收站 → 设置贴底。
- 路径栏：可点击面包屑（首页/盘符起），右侧"项目数/已选"与剩余空间；盘符 crumb 跳过 `Path::iter` 的 `RootDir` 组件。
- 检查器：真实缩略图（240×152）、名称/类型、大小/修改/尺寸/位置、底部"打开/打开位置"。
- 菜单：`paint_context_menu` 现在跟随明暗（浅色白底、深色 `#16181D`）；此前浅色模式是深底深字，读不出来。删除确认同样跟随。
- 旧的"新建"下拉及其死代码已删：`Hover::{New, Tool, NewMenu}`、`App::new_menu`、`Scene::{count_text,new_menu,new_menu_hover}`、`Layout::{new_menu,new_menu_row}`。新建入口统一走"…"菜单。

**调试钩子**（无鼠标出图）：
- `WINOVA_FILEMAN_DARK=1` / `=0` 强制明/深；不设 = 跟随系统。
- `WINOVA_FILEMAN_STATE` 是包含匹配的逗号列表：
  - `grid` 网格；`inspector` 开检查器；`menu` 打开"…"菜单；`hoverdots` 让三个窗控点显示字形；`rename` 进入重命名；`select` 选中第一行；`ctx` 在 (520,210) 开上下文菜单；`tabs` 开两个 tab；`search` 填 "co" 并聚焦；`confirm` 显示删除确认。

**验收证据（2026-12-03 02:16）**：
- `cargo test -p winova-fileman` 8 passed；`cargo check -p winova` 通过；`cargo build --release -p winova-fileman -p winova` 通过。
- release fileman：类 `MuelleFileman`、可见、PID 36172、rect (120,80,1520,940)。
- 像素：深色侧栏 (44,47,52)、卡片 (21,23,28)；浅色侧栏 (252,253,254)、卡片 (255,255,255)。
- 图已归档：`docs/screenshots/fileman-finder-{light,dark-glass,window-controls-hover,menu-light}.png`；设计稿在 `docs/design/`。

**已知偏差**：视图只有列表/网格两档（没有访达的分栏/画廊）；行内图标沿用旧 plate 语言，不是 macOS 纸片图标。

**fileman 专属坑**：
1. `PrintWindow(hwnd, hdc, 2)` 能抓到 DComp 内容，但**半透明玻璃在抓图里会与白色背景合成**（深色侧栏变 (92,94,98) 灰），不能拿它判断真实玻璃；要看真实合成用 `ImageGrab.grab(bbox)`，窗口必须不被遮挡。
2. 用 `PostMessage` 模拟 hover 会让 `TrackMouseEvent` 立刻收到 `WM_MOUSELEAVE`（真实指针不在窗口上），状态被清掉——截图用 `WINOVA_FILEMAN_STATE=hoverdots`，别靠鼠标消息。
3. `rustfmt <main.rs>` 会**递归格式化子模块**（`com_host.rs` 也被重排）；格式完检查 `git status`，把不打算改的文件 `git checkout --` 回去。
4. 运行中的 `winova-fileman.exe` 会锁 `target/release`，构建报 `os error 5` 时先 `taskkill //IM winova-fileman.exe //F`。

---

### 7.4 桌面删除确认框闪到后面 / Dock 卡住（2026-12-03 22:30 用户报，已修）

**现象**：桌面右键 → 删除 →「删除文件」确认框闪一下被前台窗口盖住；之后 Dock 没有 hover 动画（进程没死，还能点），从 Dock 开的新窗口"动不了"。

**根因是两件事叠在一起**：
1. `desktop.rs` 的菜单行 `ICON_DELETE` 直接调 `desktop_shell::recycle(self.hwnd, …)` —— `IFileOperation::PerformOperations` 的**模态泵跑在 dock 的 UI 线程**里，主循环被挂住：动画/重绘停、指针消息进了模态框，所以 Dock 像死了、新窗口也不响应拖动。
2. `SetOwnerWindow(桌面 HWND)`：桌面层在 Z 序**最底**，而 owned 窗口只叠在 owner 正上方 ⇒ 确认框永远在所有应用窗口之下（"闪一下就到后面"）。

**修法**（三个改动）：
- `Desktop::recycle_parsings()`：`recycle_selection`（Delete 键）与 `ICON_DELETE`（菜单）共用，都丢给 `shell_work` 的 worker 进程。
- `desktop_shell::dialog_owner()`：worker 里建一个 **hidden 0×0 `WS_EX_TOPMOST|WS_EX_TOOLWINDOW` 的 `STATIC` 窗口**当 owner。owned 窗口叠在 owner 上方 ⇒ 对话框进 topmost 带，压在所有应用（含 dock 自己的 topmost 条）之上。
- `shell_work::Action::run` 的 `owner` 从 `HWND::default()` 改成 `dialog_owner()`，顺带修好 `files::recycle` / `files::transfer` / `EmptyBin` 同一类无主对话框。

**验证**（`WINOVA_DESKTOP_MENU=A8VMDQ` + `WINOVA_MENU_SELFTEST=删除` 无鼠标驱动真实菜单）：修复前 owner=桌面 HWND、Z 序第 6、被 QQ 盖住；修复后 `topmost=true`、Z 序第 0、`GetGUIThreadInfo().hwndActive` 就是它；点「是」文件进 `$Recycle.Bin` 且 worker rc=0，「否」/`WM_CLOSE` 文件留在原地；空闲 `desktop.log` 零增长；`cargo test` 110+9+125 passed。

**没解决的小尾巴**：确认框是 topmost 但**不是 foreground**（dock 的 Progman 是 `WS_EX_NOACTIVATE`，worker 拿不到前台权），键盘 Y/N 要先点一下鼠标。要补得让 dock 在 dispatch 时把前台权交出去。

**探针新增**：`menu::selftest_row(label)`；`WINOVA_MENU_SELFTEST` 现在支持中文标签（纯数字仍按行号）。

**顺带发现（未动手）**：桌面躺着 `$R9H5DFP.jpg` / `$RA8VMDQ.png` 两个回收站 payload 名的文件，对应 `$I` 记录的 origin 是桌面真名、payload 已不在 `$Recycle.Bin` —— 有过一次"把 `$R` 原样搬到桌面"的还原/拖出。用户说的「回收站有点小问题」很可能就是这个，等他描述。

---

### 7.5 动效统一 / 抗锯齿 / 响应速度（2026-12-03 22:45–23:40）

用户要求：「所有相似的设计都要复用」「每次开工先考虑设置联动、讲清楚给我看再动手」「别自作聪明」。**这已写进 §1.2，任何视觉/动效改动照做。**

#### 7.5.1 术语教训（别再犯）

- **「寻访」= `winova-fileman.exe`（Finder 音译），不是启动台。** 我在 launchpad.rs 里折腾了两轮光标，被用户骂；所有改动已手动逐处回退，**保留用户自己的 AppsWatch 改动**，`git diff` 里 launchpad.rs 只剩他的内容。
- 用户嫌我自绘光标。系统自带光标只能用 `IDC_HAND` 等；真正的问题在 OLE：`crates/muelle-shell/src/dragdrop.rs::GiveFeedback` 原来返回 `S_OK`（语义是"源自己设了光标"却从没设过），改成 `HRESULT(0x0004_0102)`（=`DRAGDROP_S_USEDEFAULTCURSORS`，windows crate 不导出该常量）。

#### 7.5.2 已落地：动效 token（第一刀，零视觉变化）

- 新建 **`crates/muelle-core/src/motion.rs`**（`lib.rs` 已 `pub mod motion`）：`duration::{FAST=0.12, BASE=0.20, SLOW=0.26}`、`omega::{FOLLOW=32, PANEL=30, FLIGHT=22}`、`ease_out_cubic` / `ease_in_cubic`、带牛顿迭代+二分兜底的 `Bezier`。
- **曲线数值必须有出处**：`STANDARD = (0.25, 0.1, 0.25, 1)` 是 Apple 官方文档 `kCAMediaTimingFunctionDefault` 明写的控制点（自 macOS 10.6 起就是"most system animations"的默认）；`ENTER=(0,0,0.58,1)` / `EXIT=(0.42,0,1,1)` 是 W3C 的 ease-out / ease-in。**我曾编造 `(0.16,1,0.3,1)`，已作废，别再用。** Apple 从未公开 macOS 27 / Liquid Glass 的曲线参数。
- 3 处手写 `1-(1-t)³` 已改为 `ease_out_cubic`：quicklook.rs ×2、multi_window_view.rs ×1。fileman 因此新增 `muelle-core` 依赖。visual 不变，65 个 core 单测通过。
- **`apps/dock/src/panel_clock.rs`（已落地，12-04 00:30 部署）**：5 个面板（控制中心/HUD/搜索/网络/通知）原来各写一份 `last_frame + dt.min(0.05) + reduce_motion + appear.step`，现在统一成 `PanelClock { show(), hide(), restart(), restart_at(), advance() -> f32, value(), settled(), opening() }`。视觉映射仍留在各面板。
  - 顺带修了一个真 bug：`network_panel` / `notification_panel` 原来**从不检查 `reduce_motion`**，用户关了动效这两个面板照样滑入。
  - 验证：`cargo check` 零警告、`cargo test -p winova` 125 passed、`WinovaSearch` 由 `WM_APP+14` 驱动可见后正常关闭、截图内容完整。
- **ω 已统一（12-04 00:35 部署）**：5 个面板全部改用 `motion::omega::PANEL`（30）。原来 `control_center` 是 26、`search_panel` 是 **52**（0.115s，比别的快一倍）、其余 30；搜索面板实测 90ms 时明显半透明、210ms 才落定，确认变慢生效。
- **曲线没有换成 bezier**：实测对比（`%TEMP%\curve-compare.png`）显示 **macOS 官方 default (0.25,0.1,0.25,1) 与现有弹簧 ω=30 几乎完全重合**，换 bezier 无收益还要多写一套时间驱动插值。`motion::ENTER/EXIT` 与 `duration` 暂未使用，留给以后需要固定时长的场合（如飞行）。
- **圆角已统一（12-04 00:40 部署）**：`muelle_ui::SHEET_RADIUS = 20.0`，dock 为此新增 `muelle-ui` 依赖；控制中心/网络/通知（原 21）与搜索（原 20）全部改用它。**菜单 8 与 HUD 13 保持不动**（各有注释说明是有意差异）。`search_panel` 的 `ROW_RADIUS=9` 未动（行圆角，另一种语义）。
- **字号暂不动**：各面板字号是内联的 `TextStyle::new(..., N * scale)`，不是常量；要统一成 `TypeScale` 必须先盘点成一张表（哪个面板哪个位置用几号），否则会改错。下一步可先出表给用户看。
- 再下一步（未开工）：从 `motion` 取 `duration::SLOW` 统一 quicklook 的 `FLY=0.26`、多窗口视图的 `OPEN_SECONDS=0.2`；以及面板/行/图标板的绘制配方（`PanelStyle`）。

#### 7.5.3 已落地：Dock 抗锯齿（根因是缩放比例，不是图标源）

- 用户说"整个 Dock 都有锯齿、缩略图也有"。先用 `WINOVA_PERF_PROBE` 排除 DPI（实测 96 / 100%）。
- 写了 `crates/muelle-shell/examples/icon_sizes.rs`（请求 32/48/96/128/160/256，写 BMP；**example 里必须自己 `CoInitializeEx`**，否则 `SHCreateItemFromParsingName` 全失败）。实测 Edge 图标 160 是原生渲染，不是从 48 放大——**图标源无辜**。
- 真凶：`app.rs` 的 `prepare_assets((MAX_MAGNIFIED_SIZE * scale)...)` 把图标一律按 **160** 请求，静止显示 48 ⇒ **3.3 倍缩小**；DirectComposition 无 mipmap，只用 2×2 双线性，160 上 2-3 px 的圆角过渡被压成 0.6 px。D2D 的 `HIGH_QUALITY_CUBIC` 救不了，缩放发生在合成阶段。
- 修法：改成按 `config.magnified_size.max(config.icon_size)`（默认 77）请求。静止 77→48 只缩 1.6×，悬停 77 是 1:1。微信图标左上角逐像素实测：过渡 **0-1 px → 2-3 px**；显存反而降到约 1/4。
- **权衡**：用户把「放大尺寸」调到 160 时静止又会缩 3.3×，锯齿回来一点。用户说"视觉优先、不动那个内存优化"，已按此办。

#### 7.5.4 已落地：开/关应用后圆点与跳动延迟

- 实测（`WINOVA_PERF_PROBE=1` + 启动 notepad）：23:35:55 启动，**23:35:56.341 才 sync**，延迟约 1 秒；单次 sync 稳态 28–40ms。
- 根因：`SHELLHOOK` 的默认分支对每条未处理消息（created / redraw / activated）都用 `SetTimer(SYNC_TIMER, 40ms)` —— 同 id 重设 = debounce **没有上限**，启动/关闭的消息流把重读一路往后推。
- 修法：`App` 新增 `sync_since: Option<Instant>` 与 `App::request_sync(delay_ms)`：首次请求记时点，累计超过 **120ms** 就直接执行 `sync()` 不再推。3 个入口（minimize 确认、桌面 cloak、shell hook 默认）统一改走它；`WM_TIMER` 的 SYNC_TIMER 分支清空 `sync_since`。
- **23:37 已重建、23:39:55 已部署**。尚未做开关循环复测（交接后第一件事可补：开 `WINOVA_PERF_PROBE`，开关 notepad 看 sync 时间戳间隔是否 ≤120ms）。

#### 7.5.5 方案讨论结论（别重新提议）

- **帧率统一：划掉。** 两套驱动不是重复（dock 主循环 `DwmFlush` 跟合成器，面板独立 `WM_TIMER`）；`DwmFlush` 空闲时立即返回，控不了帧率；Lite 档降帧率方向错误（低端机瓶颈是 GPU）。`dt.min(0.05)` 是防大跳兜底，保留。
- **组件统一：抽"配方"不抽"组件"。** 右键菜单 30px 行、控制中心 21 圆角、HUD 13 圆角、菜单 8 圆角（后两个有注释说明理由，**是有意差异，不许归一**）。`network_panel.rs:89` 注释自认"same numbers the control centre uses" = 复制维持一致，这类才该提取成 `PanelStyle { radius, pad, shadow, tone, row_height }`。
- **三层**：L1 视觉 token（三端共享，settings 是 WebView 用构建脚本生成 CSS 变量）；L2 绘制配方（面板抓屏→色调→圆角遮罩→阴影、行、图标板）；L3 动画。**settings 只共享 token，不共享 D2D 代码**；三个进程的消息循环不合并。
- **缩略图锯齿：不修。** 走 `DwmUpdateThumbnailProperties`，DWM 自己缩放、质量不可控；最小化窗口的 DWM 本来就不产新帧（缩略图是最后一帧，"实时"在最小化窗口上不成立）；42×24 从 1920×1080 缩是 **45 倍**，单次采样救不回来，需 mipmap 链。用户问过要不要改成大图标+标题，未答复。

---

## 8. 工作区与 git（交接时）

`git status --short`（12-04 13:03：**55 项；36 个 M、19 个 ??**）：

```
 M AGENTS.md
 M Cargo.lock
 M HANDOFF.md
 M apps/dock/Cargo.toml                    ← 新增 muelle-core/muelle-ui 依赖
 M apps/dock/src/{app,control_center,desktop,desktop_shell,file_manager,hud,launchpad,
                  main,menu,multi_window_view,network_panel,notification_panel,
                  search_panel,shell_work,strings,widgets/mod}.rs
 M apps/fileman/Cargo.toml                 ← 新增 muelle-core 依赖
 M apps/fileman/src/{layout,main,model,view}.rs
 M apps/shellhost/src/{lib,shellwindows}.rs
 M crates/muelle-core/src/lib.rs           ← pub mod motion
 M crates/muelle-shell/Cargo.toml
 M crates/muelle-shell/src/{apps,dragdrop,recycle_bin,tracker}.rs
 M crates/muelle-ui/src/{icons,lib,theme}.rs  ← lib.rs pub use SHEET_RADIUS；theme.rs 新 token
?? apps/dock/assets/winova-filemanager.png
?? apps/dock/src/panel_clock.rs            ← 新：5 面板共用入场时钟
?? apps/fileman/assets/
?? apps/fileman/src/{memory,quicklook,watch}.rs
?? crates/muelle-core/src/motion.rs        ← 新：动效 token
?? crates/muelle-shell/examples/{app_item,icon_sizes}.rs
?? docs/design/fileman-finder-light-dark.{svg,png,py}
?? docs/screenshots/{dock-glass-before-after,fileman-finder-light,fileman-finder-dark-glass,
                    fileman-finder-menu-light,fileman-finder-window-controls-hover}.png
?? logs/registry-682159D9-backup-20261203.reg   ← 不入库
?? sample/icon-layout.ai                        ← 设计源文件，不入库
```

- 最新提交：`c277e47 build: add IWebBrowser/IWebBrowserApp feature gates for shellhost`（2026-12-03 00:59）。
- **六批成果全都没提交**（§7.1–§7.5）。**必须先问用户**，不要自作主张拆 commit。
- 两个 release exe：`winova.exe` **12-04 00:39:22**、`winova-fileman.exe` **12-03 23:18:51**，包含全部未提交改动；**不要 `git checkout` 这些源码后直接交付旧 exe**。
- `logs/*.reg`、`sample/icon-layout.ai` 不入库；`*.png` 截图/设计稿是否入库要问用户。
- 临时诊断图/脚本在 `C:\Users\Administrator\AppData\Local\Temp\`（`icon-test/`、`winova-del-test/`、`winova-cursor/`），**不在仓库里**，交接时不用管。

---

## 9. 接下来最合理的顺序（换号后）

1. **先核对基线**：git **55 项**未提交、HEAD `c277e47`、`cargo test -p winova -p muelle-core -p muelle-shell -p winova-fileman` = **65+125+110+9+1 passed**、dock 进程 StartTime **12-04 11:37:54**（PID 11468/9444/1904）、exe mtime 00:39:22 且源码全部更早、`apps.json` 244 条无 ZCode。`.workbuddy/memory/2026-12-03.md` 与 `2026-12-04.md` 有全部记录。
2. **等用户说回收站的"小问题"**——他换号前明确说过"待会儿跟你说"，至今没描述。第一优先级，**别猜别动手**。
3. **字号表（用户点名要做）**：他说「那你整理这张表吧」。先**出表**（哪个面板哪个位置用几号字号、对应 `TypeScale` 的哪一档），给他看过再改代码。各面板字号是内联 `TextStyle::new(..., N * scale)`，不是常量，直接替换会改错。
4. **补一个实测**：`WINOVA_PERF_PROBE=1` 重启，开关 notepad 若干次，读 `%LOCALAPPDATA%\Winova\perf.log` 确认 `sync` 与上一次的间隔 ≤120ms（§7.5.4 的修复已部署但未做开关循环复测）。
5. **动效/组件统一剩下的刀**（用户已原则同意「所有相似设计都要复用」）：面板/行/图标板绘制配方（`PanelStyle`）、`duration::SLOW` 统一 quicklook `FLY=0.26` 与多窗口 `OPEN_SECONDS=0.2`。**有视觉变化，先出对比让用户看过再动**，动手前按 §1.2 写清「改哪个 token、跟哪个设置项联动、精简档表现」。`PanelClock` / ω 统一 / 圆角统一已完成，别重做。
6. **等用户定缩略图**：我建议不修（§7.5.5）；他问过要不要改成"大图标 + 标题"，未答复。
7. 用户批准后按 §8 问清楚再 commit；**不要自作主张拆**。
8. 让用户重启 WorkBuddy，确认 message-only 的 shellhost 生效、`Shell Browser` 不再出现；随后删 `.bak8`。
9. 后续可做（用户没点名，别擅自开工）：视觉 token 三端生成（settings WebView 用构建脚本出 CSS 变量）、画廊视图、彩色标签、macOS 纸片图标；索引服务提权安装；托盘点击/右键转发；通知中心 P4。
10. `Winlogon\Shell` P6 属于真正切 shell，**未经用户点名绝对不碰**。

---

## 10. 验收配方（可直接抄）

### 10.1 列窗口 / 进程证据

```python
import ctypes
from ctypes import wintypes
u = ctypes.WinDLL("user32")
P = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
rows = []
def cb(h, _):
    b = ctypes.create_unicode_buffer(128); u.GetClassNameW(h, b, 128)
    if b.value.startswith("Winova") or b.value == "MuelleFileman":
        pid = wintypes.DWORD(); u.GetWindowThreadProcessId(h, ctypes.byref(pid))
        r = wintypes.RECT(); u.GetWindowRect(h, ctypes.byref(r))
        rows.append((b.value, u.IsWindowVisible(h), pid.value,
                     (r.left, r.top, r.right, r.bottom)))
    return True
u.EnumWindows(P(cb), 0)
for row in rows: print(row)
```

进程 StartTime：
```powershell
Get-Process winova,winova-fileman -ErrorAction SilentlyContinue |
  Select-Object Id,StartTime,MainWindowHandle | Format-Table -AutoSize
```

### 10.2 抓 fileman 的 D2D 画面（PrintWindow，可遮挡）

见本次交接前的 `cap_fm.py`（`C:\Users\Administrator\.claude\jobs\5244f239\tmp\cap_fm.py`，临时目录可能被清理）：
枚举 `MuelleFileman` → `PrintWindow(hwnd, mem, 2)` → `GetDIBits` → `Image.frombytes("RGB", ..., "raw", "BGRX")`。
注意：玻璃会与白底合成，只用于看内容区/控件，不用于判断毛玻璃颜色。

### 10.3 真实玻璃（ImageGrab）

```python
from PIL import ImageGrab
img = ImageGrab.grab(bbox=(left, top, right, bottom))  # 窗口必须可见、不被遮挡
```
本机窗口 bbox 通常是 (120,80,1520,940)。

### 10.4 fileman 状态出图

```bash
WINOVA_FILEMAN_DARK=0 WINOVA_FILEMAN_STATE=hoverdots ./target/quick/winova-fileman.exe
# 另开一个终端跑抓图脚本；完成后 taskkill //IM winova-fileman.exe //F
```

### 10.5 延迟 / 菜单探针

- `G:/Coding/tmp/latency_probe.py`（`SendMessageTimeout(WM_NULL)`，p50/p99/max）。
- `WINOVA_PERF_PROBE=1` → `%LOCALAPPDATA%\Winova\perf.log`。
- `WINOVA_MENU_PROBE=1` → `menu.log`。
- `scripts/post-message.ps1`、`scripts/list-windows.ps1`、`scripts/grab.py`、`scripts/perf-probe.ps1`。

---

## 11. 文档索引

| 文件 | 用途 |
|---|---|
| `CLAUDE.md` | 项目级操作约束（构建、消息钩子、验证纪律、子代理规则） |
| `AGENTS.md` | 范围契约：放弃哪些 Windows 功能、为什么、开源怎么解释 |
| `HANDOFF.md` | **本文**：前半是当前交接，后半是历史档案（逐轮状态快照、踩过的坑、实测数据） |
| `HANDOFF-CONTEXT.md` | 更早的"为什么"记录，部分结论已过期 |
| `docs/roadmap-solo-shell.md` | P0–P7 拿掉 explorer 的分阶段计划 |
| `.claude/skills/winova-verify/SKILL.md` | 硬判据验收流程 |
| `.claude/skills/winova-visual/SKILL.md` | 视觉/主题规范（颜色只从 Theme 取、单层模糊、22.5% 图标圆角） |
| `.claude/skills/winova-shell-ops/SKILL.md` | 动 Explorer/注册表的审批、备份、回滚 |
| `docs/design/fileman-finder-light-dark.*` | 寻访设计稿（SVG 源、PNG 成品、PY 生成器） |
| `docs/screenshots/fileman-finder-*.png` | 寻访实机验收图 |
| `crates/muelle-shell/examples/app_item.rs` | 诊断工具：打印任意 AppsFolder item 的 5 种 display name + 全部 shell 属性（ZCode 残留就是靠它定位的） |

---

## 12. 第一小时该做什么（换号后）

1. 读 `AGENTS.md`（范围契约）+ `CLAUDE.md` + 本文 §0–§12；需要考古再往下翻「历史档案」。
2. `git status` / `git log -1`：确认工作区 **55 项**未提交、HEAD `c277e47`，别丢六批成果。
3. `cargo test -p winova -p muelle-core -p muelle-shell -p winova-fileman`：**65+125+110+9+1 passed** 才算基线正常。
4. 核对运行态：`Get-Process winova` 三个进程（**12-04 11:37:54 启动**，PID 11468/9444/1904）、`Win32_Process.ExecutablePath` 指向 G 盘正式 exe、`%LOCALAPPDATA%\Winova\apps.json` 244 条且无 ZCode。用户 12:30 怀疑跑的不是最新版，**已证伪**：exe mtime 00:39:22 < 进程 StartTime，且无源码更新。
5. 看 `docs/screenshots/` 五张图与 `docs/design/fileman-finder-light-dark.svg`，理解寻访长什么样。
6. **向用户确认下一步，特别问回收站那个"小问题"是什么**；字号表他说过「那你整理这张表吧」，可先出表给他看；不要主动改代码、不要主动提交、不要碰 `Winlogon\Shell`。
7. 如果要跑/重启 dock：`taskkill //IM winova.exe //F` → 重建 release → **若用 `CARGO_TARGET_DIR=/d/cargo-target`，必须 cp 回 G 盘 `target/release/`** → `Start-Process` 独立启动 → 核对 StartTime 与 `apps.json` 重写结果。

**可以直接贴给新账号下模型的开工提示词：**

> 读 `G:\CodeProject\AdvancedUI\AGENTS.md`、`CLAUDE.md` 和 `HANDOFF.md` 顶部的「完整交接」（§0–§12，2026-12-04 13:03 版）。按里面的红线与当前状态接手。用户又换了账号，六批成果全部未提交；他换号前说过"回收站好像有点小问题，我待会儿跟你说"（至今没描述，别猜），还说过"那你整理这张表吧"（字号表，先出表给我看）。先不要改代码、不要提交、不要碰 `Winlogon\Shell`；读完先告诉我你确认到的基线（git 55 项、65+125+110+9+1 测试、dock 12-04 11:37:54 三进程、apps.json 244 条无 ZCode），再等我指派下一步。

---

*本文由 2026-12-03 会话在交接时写成；下一次大改后请直接更新本节顶部的完整交接（§0–§12），不要把状态只埋进后面的历史快照里。*

---

# 历史档案（以下为旧 HANDOFF 正文，截至 2026-12-03 01:24；已被上文取代，只作考古）

# 📋 完整交接总览（2026-12-03 01:24，面向零上下文接手者）

> **这一节是给完全没有本项目上下文、也读不到任何历史对话的模型/工程师写的。读完这一节就能上手。**
> 下方的 `## ⭐ 当前状态速览`（多份，按时间倒序）与更后面的历史章节是 freshest 状态快照与历史论证，作为细节补充保留，不必从头读。`HANDOFF-CONTEXT.md` 写"为什么是这样"（部分结论已过期，冲突时以本总览为准）。

## 0. 你现在接手的是什么

**Winova** = 一个用 Rust 写的 Windows 桌面外壳（shell replacement），目标是完整替代 `explorer.exe`：Dock、菜单栏、Launchpad、桌面图标、小组件、HUD、托盘、壁纸宿主（WPE），外加一个自研文件管理器。

- 仓库根目录：`G:\CodeProject\AdvancedUI`，是 git 仓库，提交身份 `Muelle <muelle@local>`。
- 主程序：`apps/dock` → `winova.exe`（发布产物 `target\release\winova.exe`，**这才是正式程序**）。
- 文件管理器：`apps/fileman` → `winova-fileman.exe`。
- 共享 crate：`crates/muelle-shell`（应用枚举等）、`muelle-canvas`（D2D 画布/像素读回）、`muelle-ui`、`muelle-index`（MFT 文件名索引）。
- COM 宿主：`apps/shellhost` → `winova-shellhost.dll`，本轮刚打通 `SHOpenFolderAndSelectItems`（见 §5）。

**当前现场（2026-12-03 01:40）**：
- 工作区改动：`apps/shellhost/src/shellwindows.rs` + `apps/shellhost/src/lib.rs`（路径解析通用化 + stdio 分离，本轮成果，详见 §5）。`sample/icon-layout.ai` 是设计源文件，未跟踪、**不要入库**。
- 这台机器装着 **IFEO 钩子**：`HKLM\...\Image File Execution Options\explorer.exe` 的 `Debugger` = `...\target\release\winova-fileman.exe`。任何 `explorer.exe` 都会被拦成 fileman，`explorer` 进程一个都起不来。回滚：`winova.exe --restore-ifeo`（需管理员）。
- `SHOpenFolderAndSelectItems` 已从 `E_ABORT` / `E_NOINTERFACE` / 20s 超时做到 **`S_OK`（31–297ms）+ 任意路径正确解析 + 正确选中**，真实 WorkBuddy 已复验。这是本轮最重要的成果。
- `FindWindowSW` 的句柄已改成 **message-only 窗口**，shell32 对它调 `ShowWindow` 不会再弹出 "Shell Browser" 方框（旧 DLL 的进程需重启才生效）。
- 从终端拉起的 winova / fileman 进程会随对话结束被杀；要长期跑必须用户自己双击 exe。别把"我起了一个"当成"用户那边在跑"。
- **已加载旧 DLL 的进程不会自动换新**：`DllCanUnloadNow` 返回 `S_FALSE`（保持映射），所以 WorkBuddy 这类常驻进程要**重启后**才会用到新 DLL。

**文件管理器 UI 改版（2026-12-03 02:20，未提交）**：
- 按 macOS 访达重排：44 标题栏（tab + 红绿蓝窗控）、46 全宽毛玻璃工具栏、208 侧栏、白色/深色内容卡（左上 12 圆角）、34 行高、底部 32 路径栏。浅/深两套 `Palette::window_light / window_dark`，由系统明暗决定；侧栏、标题栏、工具栏、状态栏走 acrylic + DWM 模糊（单层）。
- 窗控点：红 × / 绿 + / 蓝 −；整组 hover 时三个点同时出字形（`Hover::Caption(_)`），与 macOS 一致。
- 上下文菜单与删除确认改为跟随明暗（此前在浅色下是深底深字，读不出来）。旧的 "新建" 下拉及其死代码（`Hover::New` / `Hover::Tool` / `new_menu`）已删，新建入口统一走"…"菜单。
- 设计稿：`docs/design/fileman-finder-light-dark.{svg,png,py}`（浅/深双窗 + 窗控 hover 小图 + 色板）。
- 调试钩子：`WINOVA_FILEMAN_DARK=0|1` 强制明暗；`WINOVA_FILEMAN_STATE=hoverdots|confirm` 可无鼠标出图。
- **与访达仍有偏差**：视图只有列表/网格两档（没有分栏/画廊）；行内图标沿用原有 plate 语言，尚未改成 macOS 的纸片形图标。

## 1. ⛔ 红线（这些是血泪教训，违反过，别再犯）

1. **禁止模拟鼠标 / 键盘**：绝不 `SetCursorPos` / `SendInput` / `mouse_event`。用户原话「不要动我鼠标你个傻逼」。界面验证走 PostMessage 级探针或无头浏览器；需要交互就在页面内做 DOM click。**启动/关闭程序本身不算**。
2. **只改点名的东西**，不顺手优化。用户拍板过的数值 = 常量，不许"顺手调整"。不要自己发明约束——用户没提的冲突就是不存在。
3. **视觉改动每步停下给用户看图**，正文压 3–5 行。视觉需求第一步要参考图或先出候选图让他指，别靠反馈猜。出图别废话。
4. **破坏性操作逐项点名授权**：「审查清单」≠「授权删除」。要清单直接写在正文里，不要写成文件。概括性授权（"这些也删了吧"）无效。删除走回收站并立刻复核。
5. **交付 = `--release`**，只编 quick 等于没交付。核对 exe mtime 晚于最后一次提交。用户分不清 quick/release，文档里要点名 release。
6. **子代理不传 `~/.workbuddy/models.json` 里的自定义模型 id**（`deepseek-flash` 等是他自己的额度，传了会 HTTP 402）。子代理不传 `model` 或用产品内置默认模型；且子代理返回值不作数——必须在 prompt 里要求它每完成一个子任务就重写一次状态文件，靠 mtime 轮询 + 独立断言命令验收。
7. **`cargo fmt --all` 会重排全仓库**（本来不是 rustfmt-clean），只对改动文件跑。
8. 称呼：我叫**芽芽**，称用户 **Nourisher**。专业问题：简洁 + 建议（结论、关键数、下一步；不铺垫不复述）。

## 2. 构建 / 验证 / 环境

**三档构建**（根 `Cargo.toml`）：
| 命令 | 用途 | 实测 |
|---|---|---|
| `cargo check --profile quick -p winova` | 快速查错 | ~2.6s |
| `cargo build --profile quick -p winova` | 日常看效果 | 增量 9s |
| `cargo build --release -p winova` | **交付** | 增量 ~30s（ThinLTO） |

- release 已定稿 = `lto = "thin"` + `codegen-units = 16`，**不开 incremental**（避免交付依赖本机构建历史）。别再试 fat LTO / rust-lld，都实测无收益。
- 测试：`cargo test -p winova`（默认 dev profile，125 passed / 8 ignored）。`cargo test --profile quick` 不可用（quick 继承 `panic=abort`）。
- 构建前先 `taskkill //IM winova.exe //F`，否则 exe 被锁报 `os error 5`。构建崩溃且"无输出+非零退出"先怀疑沙箱，关沙箱重试；先看 G 盘空间（不够就 `CARGO_TARGET_DIR` 指 D 盘）。
- **执行工具是 bash (Git Bash)**，不是 PowerShell。从 bash 调 `pwsh -File` 会被拒。Windows 斜杠开关（`/FI` `/PID`）要 `export MSYS_NO_PATHCONV=1`。跑 `.ps1` 用 PowerShell 工具。
- GUI 子系统的 `println!` 全丢；诊断用 `eprintln!` + `Popen(stderr=文件)`。

**探针 / 日志**（都在 `G:\Coding\tmp\` 或 `%LOCALAPPDATA%\Winova\`）：
- 延迟探针 `latency_probe.py`（`SendMessageTimeout(WM_NULL)`，量 UI 线程响应，不是 CPU）；性能开关 `WINOVA_PERF_PROBE=1` → `perf.log`。
- 本轮 shellhost 探针：`probe_open_folder.py`（可调 `SHOpenFolderAndSelectItems`，参数=目标路径，可选第二参数=要选中的子项）、`probe_qi_after.py`、`probe_chain.py`、`probe_pidl_diag.py`、`probe_stack.py`（栈+符号）、`probe_register_shwin.py`、`host_probe.py` 等。
- 日志：`shellwindows.log`（COM 调用链）、`com-host.log`、`hooked.log`（每次被 IFEO 拦的 argv）、`starts.log`、`desktop.log`、`fullscreen.log`、`menu` 用 `WINOVA_MENU_PROBE=1`。
- 深色主题测试：启动时**系统主题是权威**，`config.json` 的 `dark` 会被覆盖写回。要测深色改 `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize` 的 `AppsUseLightTheme`/`SystemUsesLightTheme` = 0 再重启，测完改回 **1/1**。

## 3. 架构关键事实（仍有效，别重新发明）

- **渲染栈单栈**：D2D + DComp。不引 wgpu/WebView/Electron/.NET。
- **弹出面板（右键菜单 / 设置窗）是分层窗口**：`WS_EX_LAYERED` + DIB，`UpdateLayeredWindow(ULW_ALPHA)` 一次交付位置/尺寸/像素/可见性。**坑**：`UpdateLayeredWindow` 只更新位图不让窗口可见，`present` 末尾必须 `ShowWindow(SW_SHOWNA)`。面板整体交付 → hover/滚动/勾选都是整面重绘，改状态忘了重绘 = "点了没反应"。像素读回走 `device.rs::paint_pixels`，**别用 `CreateBitmapFromDxgiSurface`**（必 `E_INVALIDARG`）。
- **`WS_EX_NOREDIRECTIONBITMAP` + 合成树的窗口首帧不含合成树**（只有 DWM backdrop + 圆角）——这就是"透明框"的成因，六种时序都消不掉，只能换结构（已换成分层窗口）。
- **玻璃材质已统一**：`glass::tint(tone)` 单参数、`SURFACE_ALPHA=114`，不再有 TEXT/IMAGE 两层。
- 控制中心"透明底" = Win11 Mica → 必须 `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_NONE`；卡片不画阴影。
- **托盘只由主人告知**：增删改靠 `Shell_NotifyIcon`，程序退出/崩溃什么都不发 → 必须定时 `sweep()`（2.5s，挂 `self.input`，`WM_TIMER` 只发给设时窗口）。协议：Electron 系（QQ/微信4/WorkBuddy）是纯 v3，v0/v3 要 DOWN+UP 都发；v4 才发 `NIN_SELECT`。
- **Z 序链**：`CARD×N > HIT（点击层）> DESK > 自家 Progman > runtime Progman`；`SetWindowPos(hwnd, Some(ref))` 是把 hwnd 放到 ref **下面**。`reassert_now` 每趟都跑，任何无条件搬动都会变成全屏重合成闪烁——**重排必须幂等**，空闲 `desktop.log` 必须零增长。
- **无 explorer**：`SPI_SETWORKAREA` 自管；`WM_DISPLAYCHANGE` 先 `fit_to_screen()`；WPE 自建 `Progman`/`WorkerW` 并响应 `0x052C`。
- **性能口径**：验收看 `SendMessageTimeout(WM_NULL)` 的 p99，不看 CPU（曾出现 CPU 1.4% 但 p99 271ms）。五个根因已修（GetPixel 读屏、display_sizes、菜单栏整树重建、全进程快照、sync 重复全量），运行期 p99 0.65ms。阻塞型 API 在 UI 线程上是死刑，缓存或换批量接口。
- **全屏游戏指针错位已定案**：用户 CS2 跑 1280×960 + NVIDIA 全屏拉伸，Alt+Tab 回来后窗口被放大到 1920×1080 但内部仍按 1280 换算 → 偏左 1/3。修法：先 `resize_window()`（异步+读回校验，8×90ms），改得动才 `tracker::set_display_mode(w,h)`，失败全还原；目标取 `App::game_mode`，无记录退回 `bounce_display_mode()`；触发在 `away` 置后再回前台且非最小化，独立线程 sleep 450ms 复查。**修复绝不能挂 UI 定时器**（`FULLSCREEN_TIMER` 会被同函数末尾 3s 轮询覆盖）。用户 12-02 明确要求"先放着"，别删现有兜底。
- **全屏让位范围**：只在前台是游戏且非最小化时隐藏 Dock/菜单栏；最小化或 Alt+Tab 到桌面必须显示。
- **应用枚举**：`shell:AppsFolder` 是唯一主源（含本地化名），不要再扫 Start Menu 物理 `.lnk`；注册表 `Uninstall` 只兜底。
- **Launchpad**：`launchpad.json` 存 `folders`/`seeded`/`order`（不存 index）。切页只改 `slide.target` + 圆点 + 命中，**绝不 `layout_grid()`**（246 图块×COM 调用会卡）。改文件夹结构走 `current_slots()` → `repair_slots()` → `adopt_slots()`，新文件夹用 `fresh_folder_name()` 去重。编辑模式入口：右键图标第一行「排列图标」/右键空白/长按 430ms。

## 4. 小组件（设计稿定稿，实现未开工）

参考稿 `G:/Coding/tmp/wx-ref/widgets/winova-widgets.html`。时钟：圆形纯色盘、12 刻线+12 数字、时针红 `#D8412F`、无渐变高光；系统占用：正方形粗同心环+三行文字无进度条；音乐：方形封面；天气 12 态低饱和。动效走 DComp Animation，静止 CPU 0。数据 Open-Meteo 默认（和风可选，凭据 `%APPDATA%\Winova\qweather.json`）。**动手前先给用户看候选图**（用户敲板才接前端）。

## 5. 🔥 本轮核心成果：`SHOpenFolderAndSelectItems` 完整交接

### 5.1 问题背景
用户要求"在文件夹中显示"（Chromium/WorkBuddy 的 `showItemInFolder`、Tauri 的 `reveal_item_in_dir`）在这台**没有 explorer** 的机器上可用。这条 API 不是启动一个文件管理器，而是**向正在运行的外壳要一个文件夹视图服务**——没有 shell 就超时。

### 5.2 走过的死路（全部实测证伪，别再重走）
- **改文件关联 / verb / DelegateExecute**：无效。shell 不读注册表这些（`SHOpenFolderAndSelectItems` 激活的类和注册表改的东西无关）。`explore` verb 本机是坏的（`REGDB_E_CLASSNOTREG`）。
- **`explorer.exe /factory,{682159d9}`（CLSID_DesktopExplorerHost）顶替**：不注册直接退 → 203s `E_ABORT`；注册但返 `E_NOTIMPL` → SCM 重启 3 轮 348s；交出裸 `IUnknown` → 22s 后弹框"不支持此接口"；交出完整 `IShellWindows` → 一样 22s 且一个方法都不调。**根因**：`IExplorerFactory {a86304a7}` 在 Windows 没有 proxy/stub，跨进程必然 `E_NOINTERFACE`。
- **`IShellWindows::RegisterPending`/`Register` 把窗口注册成 shell window**（Explorer++/Directory Opus/xplorer²/AHK 的做法）：本机能注册成功、跨进程可见，但 `SHOpenFolderAndSelectItems` 一次都没查 `IShellWindows`，仍 20s。
- **20s 等待的真凶**：用自解栈 + 微软公共符号（`G:\Coding\sym`，`dbghelp` 的 `StackWalk64`，`SizeOfStruct` 必须写 **88**）抓到调用链 `SHOpenFolderAndSelectItems` → `shell32!SHOpenOrGetFolderView` → 泵消息等约 20s → `E_ABORT`；卡住线程 RIP = `win32u!NtUserMsgWaitForMultipleObjectsEx`。**它要的是一个现成的文件夹视图，不是进程/注册表/DCOM。**
- ProcMon 无 CLI 过滤/导出，无过滤 2 分钟就 1.5GB，**不适合查这种等待**；用解栈。

### 5.3 真正打通的调用链（关键发现）
用户拍板"做那个贵的"（自研 shell 视图栈）。实际用 **QI 日志代理**（在 `FindWindowSW` 返回的 `IDispatch` 外包一层记录 QI IID）精准定位到 shell 真正要的接口——**不是 IShellBrowser/IShellView，而是 `IWebBrowserApp`** `{0002DF05-0000-0000-C000-000000000046}`。

实测调用链（`%LOCALAPPDATA%\Winova\shellwindows.log`）：
1. `IShellWindows::FindWindowSW(SWC_DESKTOP)` → 返回 Browser（IDispatch）
2. QI `IWebBrowserApp` → OK
3. `IWebBrowser::Document()` → 返回 Browser **自身**
4. `IServiceProvider::QueryService(service={CDE725B0-CCC9-4519-917E-325D72FAB4CE}, riid=IShellView)` → **注意 service ID 不是 `SID_STopLevelBrowser`！所以 QueryService 对任何 service ID 都返回 Browser**
5. `IShellView::SelectItem(pidl, 0x1D)` → `S_OK`

返回值：`SHOpenFolderAndSelectItems` = **`S_OK`（259ms）**，此前是 `E_NOINTERFACE`（4ms）/ `E_FAIL`（273ms）/ 20s 超时。

### 5.4 路径解析：文件夹上下文来自 `FindWindowSW` 的 location（2026-12-03 01:40 完成）
`SelectItem` 收到的 PIDL 是**单段子 PIDL**（含 8.3 短名 `ADVANC~1` + Unicode 长名 `AdvancedUI`），`SHGetPathFromIDListW` 把它当桌面子项解析成 `C:\Users\Administrator\Desktop\AdvancedUI`，而不是目标 `G:\CodeProject\AdvancedUI`。

**关键发现：文件夹上下文就在 `FindWindowSW` 的 `location` 参数里。** shell32 调用 `FindWindowSW(class=1, options=3, location=...)` 时，`location` 是一个 **`VT_ARRAY|VT_UI1` 的 VARIANT，内容是目标文件夹的绝对 PIDL**（日志实测 `VT_ARRAY len=237 path="G:\CodeProject\AdvancedUI"`）。我们无条件返回自己的浏览器，shell32 便认为这个浏览器正显示该文件夹，随后把**相对该文件夹的子 PIDL** 传给 `SelectItem`。`Navigate` / `IPersistFolder::Initialize` / `BrowseObject` 在整个调用链里从未被调用，所以之前靠它们存 `FOLDER_PATH` 一直是空的。

当前实现（`apps/shellhost/src/shellwindows.rs`）：
- `location_path(VARIANT)`：从 `FindWindowSW` 的 location 里取路径（支持 `VT_ARRAY|VT_UI1` 的绝对 PIDL 与 `VT_BSTR` 两种形态）；每次 `FindWindowSW` 都**重写** `FOLDER_PATH`（空则清空，避免旧上下文串到下一次调用）。
- `resolve_item(pidl)`（`Browser::SelectItem` 与 `View::SelectItem` 共用）：取子 PIDL 解析结果的末段文件名，拼到 `FOLDER_PATH` 上；存在则用，**不存在则返回文件夹本身**（比打开桌面好），没有上下文时才退回裸 `SHGetPathFromIDListW`。
- **旧的"硬编码根目录搜索"已删除**（`G:\CodeProject` / `G:\` / `C:\Users\Administrator` 那套 heuristic）。它有两个问题：对任意目录不可靠，且遇到桌面同名文件会误判。
- `FOLDER_PATH` 仍由 `Navigate`/`Initialize`/`SetIDList` 兜底写入，但本链不依赖它们。

**测出并修掉的第二个 bug**：`open()` spawn fileman 时继承了调用方的 stdin/stdout/stderr。`SHOpenFolderAndSelectItems` 的调用方若在等管道 EOF（例如探针 `python ... | tail`），会一直挂住。现在三条都设为 `Stdio::null()`，探针立刻正常退出。

验证证据（`%LOCALAPPDATA%\Winova\shellwindows.log` + `Get-CimInstance`）：
```
Collection::FindWindowSW class=1 options=3 location=VT_ARRAY len=237 path="G:\CodeProject\AdvancedUI" root=VT_EMPTY
Browser::IShellView::SelectItem path="G:\CodeProject\AdvancedUI\HANDOFF.md" flags=0x1D
→ winova-fileman.exe G:\CodeProject\AdvancedUI --select G:\CodeProject\AdvancedUI\HANDOFF.md
```
另外两组（覆盖旧 heuristic 找不到的目录）：`C:\Windows\System32\drivers\etc` + `hosts` → `--select C:\Windows\System32\drivers\etc\hosts`；`...\apps\shellhost\src` + `shellwindows.rs` → 正确。三次调用 `SHOpenFolderAndSelectItems` 全部 `S_OK`（218 / 250 / 297ms）。

**真实 WorkBuddy 已复验（2026-12-03 01:43，用户确认"没问题了"）**：
```
[1796233422794] pid=14936 Collection::FindWindowSW class=1 options=3 location=VT_ARRAY len=217 path="G:\CodeProject\Web"
[1796233422804] pid=14936 Browser::IShellView::SelectItem path="G:\CodeProject\Web\Blog" flags=0x1D
```
同进程稍早还有 `G:\CodeProject\React\nourish-rn` 一次，同样正确。

### 5.4b 后续修复：`Shell Browser` 窗口不再弹出来（2026-12-03 01:45）
`FindWindowSW` 返回的句柄来自 `hidden_window()`。原来它是一个普通的隐藏顶层窗口（`WS_OVERLAPPEDWINDOW`、`STATIC`、标题 "Shell Browser"），但 **shell32 拿到句柄后会自己调 `ShowWindow`**，于是 WorkBuddy 左上角出现一个 178×100 的 "Shell Browser" 方框（2026-12-03 用户发现；Win32 探针确认 `pid=14936 class=Static visible=True style=0x14CF0000`）。

修法：改成 **message-only 窗口**（`CreateWindowExW` 的父窗口传 `HWND_MESSAGE`，尺寸 0×0）。这种窗口在系统层面无法显示，`ShowWindow` 是空操作，但仍可收消息、有线程/进程归属。验证：同一调用链 `S_OK`（31ms）、`SelectItem` 路径正确、fileman 参数正确，且进程内枚举不到可见的 "Shell Browser"。**WorkBuddy 需重启**才会加载这个版本（旧映像仍在进程里）；重启后 `.bak8` 也可删。

### 5.5 这一块的部署 / 环境细节
- 注册位置：HKCU `CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32` → `G:\CodeProject\AdvancedUI\target\release\winova_shellhost.dll`，`ThreadingModel=Both`。
- **DLL 锁**：WorkBuddy（pid 28336）加载着 `winova_shellhost.dll` 会锁文件，直接覆盖失败。流程：`CARGO_TARGET_DIR=G:/Coding/tmp/sh_build cargo build --release -p winova-shellhost` → `mv target/release/winova_shellhost.dll target/release/winova_shellhost.dll.bakN`（重命名被锁文件可以成功）→ `cp .../sh_build/release/winova_shellhost.dll target/release/`。
- 编译到临时目录是因为临时目录那份没被锁。`.bak` 备份已在 2026-12-03 01:45 **经用户授权清到回收站**；只剩 `.bak8`（被 WorkBuddy 映射锁定，**重启后可删**）。
- `qi_log` 模块已清理（2026-12-03 01:40 核对无残留）。
- HKCU `CLSID\{682159D9}`（死路实验残留）已于 01:45 删除，备份在 `logs/registry-682159D9-backup-20261203.reg`。保留 `{9BA05972}` 与 `{3f9a5c11}`。
- 编译 feature 需要 `Win32_System_Ole`、`Win32_System_Variant`、`Win32_UI_Controls`、`Win32_UI_Shell_Common` 等（已在 `Cargo.toml`）。

### 5.6 接手第一步（这一块的待办）
1. ~~重跑探针核对 SelectItem 路径~~ **已完成（01:40）**：三组路径全部 S_OK，fileman 命令行正确带 `--select`。
2. ~~通用化路径解析~~ **已完成**：改为读取 `FindWindowSW` 的 location，硬编码 heuristic 已删。
3. ~~清理 `qi_log` 模块~~ **已完成**（上一轮已移除调用与定义）。
4. ~~真实 WorkBuddy 复验~~ **已完成（01:43，用户确认）**：见 §5.4 日志。
5. ~~清理 `.bak*` 与 `CLSID\{682159D9}`~~ **已完成（01:45，用户授权）**；只剩被锁的 `.bak8`，重启 WorkBuddy 后删。
6. **待做：重启 WorkBuddy**，让 message-only 版本的 DLL 生效，之后"在文件夹中显示"不会再弹 `Shell Browser`。
7. 部署流程不变：编译到 `CARGO_TARGET_DIR=G:/Coding/tmp/sh_build` → 把 `target/release/winova_shellhost.dll` 改名成 `.bakN` → 拷新 DLL（改名被锁文件可行）。

## 6. 交付顺序 / 未验证清单

- **有中间产物（.blend / 工程文件）先给源文件，用户敲板后才接前端**。
- 未验证（需用户手测，禁模拟鼠标）：真鼠标下飞行动画观感 / "窗口叠一层"是否彻底消失、菜单 hover 与子菜单是否还闪、Winova 设置窗口视觉、关闭透明效果与 125%/150% DPI、真实 Ctrl+V（探针伪造不了修饰键）。
- IFEO 钩子/无 explorer 的长期稳定性、无 explorer 内存对比、真切 `Winlogon\Shell`（现在是并存模式，explorer 起不来但 `Winlogon\Shell` 仍是 explorer.exe）。
- 启动阶段仍有一次 `sync 1.1s` / `refresh 0.94s`（建场景 + AppBar 预留 + 图标加载），只影响开机第一次。

---

## ⭐ 当前状态速览（2026-12-03 02:20，文件管理器 Finder 化改版）

**用户点名要的**：参考 macOS 访达重做 `winova-fileman`，深色 + 浅色双模式；访达用毛玻璃的地方我们也用；右上角窗控红绿蓝；内容区左上角圆角；指针移到窗控组时像 macOS 一样浮出字形。设计稿 `docs/design/fileman-finder-light-dark.svg`（PNG/PY 同目录）。

**落地情况（`apps/fileman/src/{layout,view,model,main}.rs` + `crates/muelle-ui/src/theme.rs`）**：
- 布局：`TITLE=44`、`TOOLBAR=46`、`SIDEBAR=208`、`HEADER_H=27`、`ROW=34`、`STATUS_H=32`；内容卡 `card_rect()` 左上 12 圆角、右侧与底部伸出窗外；列头/日期/大小/种类全部右锚定。
- 主题：`Palette::window_light`（白卡 #FFFFFF、玻璃 #FBFCFE/A3、正文 #1B1F25）与 `Palette::window_dark`（#15171C、玻璃 #171A20/E8、正文 #E9ECF1）。深色玻璃 alpha 从 179 提到 232：在亮壁纸上 179 实测侧栏 (92,94,98) 发灰，232 后 (44,47,52)，接近设计稿的深色侧栏。
- 工具栏：后退/前进、当前 tab 名、搜索框、排序、“…”、属性、两档视图切换（`view_toggle` 64px）。
- 侧栏：个人收藏 / 首页 / 下载 / 文档 / 图片 / 音乐 / 设备（含 2px 占用条）/ 回收站 / 设置贴底。
- 窗控：`caption(0..2)` = 22px 命中块，红 #FF5F57 ×、绿 #28C840 +、蓝 #0A84FF −；`Hover::Caption(_)` 时三点同出 8px 字形。
- 菜单：`paint_context_menu` 不再写死 #16181D；浅色白底、深色 #16181D。删除确认同上。
- 删除的死代码：`Hover::New`、`Hover::Tool(usize)`、`Hover::NewMenu`、`App::new_menu`、`Scene::{count_text,new_menu,new_menu_hover}`、`Layout::{new_menu,new_menu_row}`；`WINOVA_FILEMAN_STATE=menu` 改为打开“…”菜单。

**证据**：
- `cargo test -p winova-fileman` 8 通过；`cargo check -p winova` 通过；`cargo build --release -p winova-fileman -p winova` 通过。
- release fileman 窗口（02:16 重建后）：类 `MuelleFileman`、可见、PID 36172、rect (120,80,1520,940)。dock 经 `Start-Process` 独立重启（PID 16832，StartTime 02:16:43，`WinovaMenuBar` 可见）。
- 图：`C:\Users\Administrator\.claude\jobs\5244f239\tmp\final_{light,dark,hover,menu_light,confirm_light}.png`（PrintWindow，含 D2D 内容）；`real_{light2,dark2}.png`（ImageGrab，含 acrylic 合成）。像素：深色侧栏 (44,47,52) / 卡片 (21,23,28)；浅色侧栏 (252,253,254) / 卡片 (255,255,255)。

**未验证 / 已知偏差**：
- 真鼠标 hover 的动画节奏没手测（宏路径只能出静态图）；用户桌面壁纸下的玻璃观感需 Nourisher 自己看。
- 视图仍只有列表/网格，没有访达的分栏视图；图标仍是旧 plate 语言。
- 未提交。改动清单：`HANDOFF.md`、`apps/fileman/src/*`、`crates/muelle-ui/src/theme.rs`、`apps/shellhost/src/{lib,shellwindows}.rs`（上一轮）、新增 `docs/design/fileman-finder-light-dark.{svg,png,py}`。

---

## ⭐ 当前状态速览（2026-12-02 21:35，Explorer 钩子：explorer.exe 在机器上已无法存在）

**这台机器现在装着 IFEO 钩子**：`HKLM\...\Image File Execution Options\explorer.exe` 的 `Debugger` = `G:\CodeProject\AdvancedUI\target\release\winova-fileman.exe`。任何 `CreateProcess("explorer.exe")` 都会变成跑 fileman，而 `explorer` 进程**一个都起不来**（实测 3 条路径后 `explorer` 计数恒为 0，`shadow.log` 零新增）。回滚：`winova.exe --restore-ifeo`（需管理员）。

### 三条会被截的路径（`G:/Coding/tmp/ifeo_probe.py` 实测）
| 调用 | 现在的结果 |
|---|---|
| `explorer.exe`（无参数，= 登录时 `userinit` 干的） | fileman 分流 → 拉起 `winova.exe` 后静默退出 |
| `explorer.exe /select,<file>` | 打开 Fileman 并选中该文件 ✅ |
| `explorer.exe /factory,{75dff2b7-…} -Embedding`（DCOM 的 shell 宿主） | 丢弃。**注意：接住它反而更糟**，见下 |
| `ShellExecute "open" <folder>` | Fileman ✅（65 ms，`Folder` 与 `Directory` 都要有 `command`，只装一个类不够） |
| `ShellExecute "explore"` / `SHOpenFolderAndSelectItems` | **已通！** `SHOpenFolderAndSelectItems` 返回 `S_OK`，259ms（见下） |

### `SHOpenFolderAndSelectItems` — **已打通**（2026-12-03 01:00，S_OK）

**旧结论作废。** 真正的路径不是 IShellBrowser/IShellView，而是 **IWebBrowserApp**。

用 QI 日志代理（在 `FindWindowSW` 返回的 `IDispatch` 外包一层记录 QI IID）抓到 shell 请求的是
`{0002DF05-0000-0000-C000-000000000046}` = **IWebBrowserApp**。之前试的 IShellFolder / IPersist* / IShellView2 全是白费。

**实测调用链**（`%LOCALAPPDATA%\Winova\shellwindows.log`）：
1. `IShellWindows::FindWindowSW(SWC_DESKTOP)` → 返回 Browser（IDispatch）
2. QI `IWebBrowserApp` → OK
3. `IWebBrowser::Document()` → 返回 Browser 自身
4. `IServiceProvider::QueryService({CDE725B0-CCC9-4519-917E-325D72FAB4CE}, IShellView)` → **服务 ID 不是 SID_STopLevelBrowser！**
5. `IShellView::SelectItem(pidl, 0x1D)` → **S_OK**

**代码**：`apps/shellhost/src/shellwindows.rs`——`IWebBrowser` + `IWebBrowserApp` 全套方法（`Navigate` 开 Fileman、`Document` 返回自身）、`QueryService` 对任何 service ID 都返回 Browser、`IShellFolder`/`IShellView2`/`IShellFolderView`/`IPersist*` 全实现、`FindWindowSW` 返回隐藏窗口句柄。

**路径解析（已解，2026-12-03 01:40）**：文件夹上下文来自第 1 步 `FindWindowSW` 的 `location` VARIANT（绝对文件夹 PIDL），`SelectItem` 的子 PIDL 拼上它即得正确路径。细节见 §5.4。

**部署注意**：WorkBuddy 加载着 `winova_shellhost.dll` 会锁文件。编译到 `G:/Coding/tmp/sh_build` 再拷。DLL 注册在 HKCU `CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32`。

- **`explore` 动词在本机是坏的**：`ShellExecuteEx("explore")` 25 ms 直接 `REGDB_E_CLASSNOTREG`。已撤销对 `{11dbb47c}` 的重定向，别重装。
- **IExplorerFactory 自定义封送**（另一条路）：`{a86304a7}` 无 proxy/stub，已实现 `IMarshal`，CoCreateInstance → ShowWindow 全通（日志 `com-host.log` / `shellhost.log`）。
- **反面参照**：微信的"在文件夹中显示"走 `explorer.exe /select,<file>`——命令行，IFEO 直接接到 Fileman ✅。

### 登录路径已实测（2026-12-02 20:41）
在**没有任何 Winova 进程**运行时 `CreateProcess("explorer.exe")`：1 秒内出现 `winova.exe`，12 秒内 dock / 菜单栏 / 桌面 / 小组件全部可见；dock 的父进程正是那条 `explorer.exe`（= fileman）。**说明装上钩子不会把开机搞成黑屏。**

### 配套兜底（都在本轮）
- `WinovaGuard` 已写进 `HKCU\...\Run`（`--guard-shell`）：dock 从未出窗 20s→ 恢复 shell；出过窗后崩 4 次探测→ 重启 dock；连续 3 次开机失败→ `boot_guard` 直接放弃并退回 Explorer。
- `guard::restore_shell()` 顺序是：撤钩子 → **若撤不掉（无管理员）就立刻重启 dock 而不是空等 30 秒** → 撤钩子成功才去启动 explorer → 启动前**先关掉影子模式**（否则影子 5 秒内把刚救回来的 explorer 杀掉，自己走进黑屏）。
- fileman 分流靠第一条参数是不是 `C:\Windows\explorer.exe`（IFEO 会把它放在 argv[0] 原位），`classify()` 是纯函数，8 个单测覆盖 no-arg / 目录 / `/select,` / `/factory` / 不存在的路径。

### 已知缺口（下一步候选，按优先级）
1. ~~`SHOpenFolderAndSelectItems` 路径解析错误~~ **已修（2026-12-03 01:40）**：上下文取自 `FindWindowSW` 的 location，三组探针 S_OK 且 fileman 参数正确。真实 WorkBuddy 需重启后复验（旧 DLL 映射在进程里）。
2. **区分两类的判据已经确定**：能用的都走命令行（`/select,`、`ShellExecute "open"` → IFEO → Fileman ✅），不能用的都走 COM。现在 COM 那条也通了（`CLSID_ShellWindows` → IWebBrowserApp）。
3. ~~`qi_log` 模块待清理~~ **已清理**。



### 性能（上一轮成果，仍然有效）
已提交 **`9a32a59`**（`app.rs` / `flight.rs` / `gfx.rs` / `main.rs` / `menubar.rs` / `usage.rs` / `widgets/mod.rs` / `system.rs` / `tracker.rs`，新增 `apps/dock/src/perf.rs`）。`cargo test -p winova` **125 passed / 8 ignored**。

> ⚠️ **哪个 exe 才是正式程序**：`target\release\winova.exe`。**改了源码就必须重编 release**——19:52 用户手开的是 13:04 的旧 release，性能修复全不在里面，于是"又开始卡了"。`target\quick` 只是日常看效果用（同样代码，少跨 crate 内联）。交付版已于 **19:56 从 `9a32a59` 重编**，同一探针复测 p99 **0.53ms** / max 60ms。
> 另：**我从终端拉起的实例会随这次对话结束被一起杀掉**，要长期跑请用户自己双击 exe。

### 量化结论（探针 `G:/Coding/tmp/latency_probe.py`，`SendMessageTimeout(WM_NULL)` 量 UI 线程响应）
| 场景 | p50 | p99 | max | >30ms |
|---|---|---|---|---|
| 改前（空闲挂机） | 0.05ms | **271ms** | 654ms | 2.9% |
| 改后（运行期 30s） | 0.06ms | **0.65ms** | 15.4ms | **0** |

CPU 全程 1.3%——**卡顿与 CPU/内存无关，是 UI 线程被同步调用占住**。

### 五个根因（按耗时排序，都已修）
1. **`system::top_backdrop_is_dark()` 每次 280ms**：用 `GetPixel` 逐点读 64 个点，每点过一次 GPU（4.4ms）。菜单栏每秒调一次 → 每秒卡 280ms。改成**一次 `BitBlt` 拷一整行到 DIB 再内存读**（2-3ms）。**回退路径已删**：`BitBlt` 失败就返回 `None`（保留上次判断），绝不再退回 64 次 `GetPixel`——那正好在桌面最忙时复发。
2. **`tracker::display_sizes()` 每个窗口枚举一遍显示模式**（最多 256 次 `EnumDisplaySettingsW`）。`sync` 里每个窗口都调 `display_sized()` → `sync` 850ms。加了 **2 秒缓存 + `invalidate_display_sizes()`**（`WM_DISPLAYCHANGE` 时清），sync 降到 80ms。
3. **菜单栏每分钟整棵树重建 949ms**：`clock_text` 一变，`apply_look` 重建全部文本。给 `Gfx` 加了**文本刷缓存**（`TextKey` = 文字/字号/字重/墨色/宽度，命中直接复用 `CompositionSurfaceBrush`，上限 512 条）。跨整分实测 **949ms → 8.7ms**。
4. **`usage::active_providers()` 每秒一次全进程快照（13-18ms）**：加 10 秒缓存。
5. **`sync` 在窗口事件风暴里重复做全量 per-window 工作**：列表与本轮相同就直接早退（只刷新 `remember_rect` + `update_fullscreen`）。这就是"打开一个程序要卡好几下"。

### 结构拆分（用户点名要的）
- `App::refresh()` 拆成 `refresh_surfaces()`（HUD + 菜单栏）与 `rebuild_dock()`（dock 场景）；`sync` 只调后者，窗口列表变化不再重建菜单栏。
- 新增 `perf` 模块：`WINOVA_PERF_PROBE=1` 时把超过阈值的 `sync` / `dock-scene` / `refresh` / `bar-look` / `tick` / `widget-paint` 写进 `%LOCALAPPDATA%\Winova\perf.log`。**下次再有人说卡，先开这个，别再猜。**

### 飞行动画
- `FRAMES_TO_AIM=2`（32ms 就放弃）改成 **`AIM_WAIT=120ms`**，且 `App::tick` 每帧对 `needs_aim()` 的 flight 重试 `aim_flights()`——dock 重建场景比飞行晚一两帧，这样起飞率不再掉。
- 实测（`flight_probe.py`，只最小化一个记事本窗口）：`flying done after 380-399ms`，改前同场景 737-1290ms。连续 6 次全部起飞。
- **"窗口叠一层"没找到独立的结构性原因**：连拍看漏斗形变正常，stand-in 与 strips 的画面一致。最可能是**掉帧让两层不同步**（p99 271ms 时 strips 一帧跳很远，替身还停在原地）。性能修好后连拍已看不到重影，但**这一条要用户真鼠标手测确认**。
- 连拍脚本 `G:/Coding/tmp/flight_probe.py`：`ShowWindow(SW_MINIMIZE)` 触发（不碰鼠标键盘），30 帧约 800ms，原始像素先存内存再落盘（否则 PNG 编码把帧距拖到 130ms）。

### 未验证
- 真实鼠标下的飞行动画观感、"叠层"是否彻底消失。
- 启动阶段仍有一次性 `sync 1.1s` / `refresh 0.94s`（建场景 + AppBar 预留 + 图标加载），开机第一次会顿一下；运行期没有。

---

## ⭐ 当前状态速览（2026-12-02 18:58，dock 名字 / 桌面重排 / 搜索输入框三处已修）

**HEAD = `a31d3c9`**（glass 单厚度 + 菜单统一命中 + 搜索滑块 + 本轮三修）。`cargo check --profile quick -p winova` 通过，`cargo test -p winova` **125 passed / 8 ignored**，`cargo build --profile quick` 成功（19 s，16 条既有 dead_code 警告）。`sample/icon-layout.ai` 仍未跟踪（设计源文件，别入库）。

### 已完成：整个项目透明材质统一
- `glass.rs` 只有一个厚度：`tint(tone)`、`SURFACE_ALPHA = 114`，`TEXT_LAYERS` / `IMAGE_LAYERS` / `stacked_alpha()` 已删除，保留 `surface_alpha()`（目前无人调用，故有 dead_code 警告）。
- 最后 3 处旧调用已改：`menu.rs`（删掉 `dark` 分支选层）、`menu_settings.rs`、`menubar.rs` 的 island。
- 已截图确认（`G:/Coding/tmp/`）：`menu-unify*.png` 亮色 dock 右键菜单、`menu-dark2*.png` 深色菜单 + dock + 菜单栏、`cc-light.png` 控制中心。文字在 114 单层下仍可读；深色档位没有变糊。
- **深色测试方法**（下次照做，别再以为 config 能切）：启动时**系统主题是权威**，`config.json` 的 `dark` 会被系统值覆盖并写回（`app.rs` 启动段）。要测深色就改 `HKCU\...\Themes\Personalize` 的 `AppsUseLightTheme` / `SystemUsesLightTheme` 为 0 再重启，测完改回 **1/1**（本次已还原，`config.json` 自动回 `dark:false`）。

### 已完成：hover / 子菜单闪烁（代码层面）
- `message_point()` 统一 `ClientToScreen` → `hit()`，轮询与鼠标消息共用一套屏幕坐标；`set_hot` 幂等，同帧同值不重绘。点击路径也走同一入口。
- **仍未手测**：真鼠标在相邻行、带子菜单行上移动是否还闪。项目铁律禁模拟鼠标，只能由用户手测；`WINOVA_MENU_PROBE=1` 会打印每次 `present` 的 `hot`，便于确认。

### 已完成：超级搜索的滑块 = HUD 的滑块，且能拖
- `apps/dock/src/search_panel.rs`：轨道改 `rgba(21,24,29,44)`（深色 `rgba(255,255,255,56)`）、填充 / 滑块头取 HUD 的白（247/224 与纯白），滑块头从 15px 圆点换成 **26×15 胶囊**，`travel` 夹住两端，去掉描边。`Palette` 新增 `rail` / `rail_fill` / `rail_knob`。
- **只能点不能拖的真因**：`WM_LBUTTONDOWN` 里算完一次比例就结束，没有 `SetCapture`、也没有 `WM_LBUTTONUP`，所以"滑块像一排按钮"。
- 新结构：`Drag { hit, value, left, span }`。按下 `press_slider` 抓轨道几何 + `SetCapture`；`WM_MOUSEMOVE` 期间只改屏幕上的值（整百分比不变就不重绘）；`WM_LBUTTONUP` / `WM_CAPTURECHANGED` 调 `release_slider`，**一次写机器**并重绘读回。写主音量前 `hud::suppress(1200)`，否则 HUD 会盖在面板正在显示的数字上。`hide()` 里释放捕获。
- 实测（PostMessage 探针，非模拟鼠标）：拖到右侧 → 行内 21% → 100% → 释放后仍 100%（重绘读回系统值，说明写入生效）；再拖回 → 21%。截图 `G:/Coding/tmp/slider-drag.png` / `slider-after.png` / `slider-21.png`。
- 已知观感：亮色面板上白色填充与面板同色，高值段轨道会"消失"，只剩胶囊（HUD 在亮色卡片上同样如此，属于同一配方）。若要更强对比，改 `rail` 深度，别改回蓝色。

### 已完成：dock 上的中文名（Q1，`8319277`）
- **根因一：名字被永久固化。** `icon_cache.rs` 用 exe 的 mtime 当条目 stamp，名字一旦写进 `%LOCALAPPDATA%\Winova\icons\*.bin` 就再也不更新 —— 而 `apps.json` 里一直有「微信」「网易云音乐」，只是没被用上。MAGIC 升到 **WDI7** 作废旧条目；并且 `names::have_localized_names()` 为假时**不写盘**（否则在名字表就绪前的那一次扫描又会把英文冻结）。
- **根因二：剪映根本不在 `shell:AppsFolder` 里。** 它的版本资源 `FileDescription=JianyingPro`，`ProductName=剪映专业版`。`names.rs` 现在两个字段一起读，**FileDescription 不含 CJK 而 ProductName 含 CJK 时取后者**（英文软件不受影响）。
- 实测：重建后的 `a2672c466519ba46-256.bin` 名字是「微信」；剪映/网易云会在 dock 再次请求图标时按新逻辑重建。`D:\Program Files (x86)\JianyingPro\JianyingPro.exe` 的版本资源已用 ctypes 读过，确认是上述两值。

### 已完成：桌面重排不再每趟搬（Q2，`d023a6a`）
- **日志是硬证据**：`desktop.log` 每趟都有 `reassert: above-anchor,cards moved=2 cards=2`，即每趟都搬。两个非幂等的修复在打架：
  1. `above-anchor` 的判据是「wallpaper host 上方的窗口 == 桌面层」，但那个缝隙里还坐着 `WinovaDesktopHit` 和 `WinovaTopScrim`，**正确栈上也恒假** → 每趟把桌面层插到 wash 下方，`reseat_hit` 再把 hit 跟上来，两个窗口每趟交叉两次；每趟还 `SetRoot` 重绑，整屏重合成。这就是「桌面/菜单闪」「卡片拖不动」（拖动途中被搬回）。
  2. `restack_below_desktop()` 里「正好是 anchor 的那张卡」会被 `SetWindowPos(card, Some(anchor))` 插到自己下面 —— 空操作却每次计为一次搬动。现在直接 `continue`。
- 判据改成 `!below_layer(self.hwnd, anchor)`（本层是否在 host 之上，而不是「紧邻」）。
- `settle_reassert()` 在 `band` / 桌面框选 / **`widgets::is_dragging()`** / **`menu::is_open()`** 时直接返回：拖动与菜单期间不做任何重排。
- 实测：`desktop.log` 停在 **7525 行**，启动 25 s 后到 30 s 后再看都是 7525（只有启动时那一次 `apps-under,hit,cards,wash` 是真修复）。改动前同样空闲会持续增长。

### 已完成：超级搜索输入框（Q3，`a31d3c9`）
- 原来 `query` 只有 `push` / `pop`，光标永远画在末尾，所以点不出光标、方向键被当作调滑块、Ctrl+V 没有处理。
- 新增 `caret_index`（**字符索引**，不是字节）；`insert_at` / `delete_before` / `delete_after` 抽成纯函数（`search_panel.rs` 底部），4 个单测覆盖中文多字节、上限、两侧删除。
- 左/右移动光标；**Shift+左/右** 保留滑块粗调，Tab 仍到下一个控件。`Field` 点击走 `caret_from_x`（`gfx::text_width` 量前缀，取最近字符边界）。Ctrl+V 读 `CF_UNICODETEXT` 并滤掉控制字符（单行）。IME 提交也插到 caret，`draw_field` 按 caret 前缀量宽度画竖线。
- `force_foreground` 在 `SetForegroundWindow` 未生效时补 `SwitchToThisWindow`（不是模拟输入，红线允许）：之前面板在前台抢不到时键盘还在下层，用户必须先点一下输入框。
- 实测（PostMessage 探针）：输入 `volumee` → ← → Backspace → 显示 `volume`，竖线停在 `e` 前；点 client x=62（`v` 之后）再输 `X` → `vXolumse`；打开面板后 `GetForegroundWindow()==WinovaSearch`。截图 `G:/Coding/tmp/q3-final.png`、`q3-click.png`。

### 未验证（换号后接着补）
0. **真实 Ctrl+V**：探针无法伪造修饰键（`GetAsyncKeyState` 读的是真键盘），粘贴路径只能手测。
1. Winova 设置窗口（需要点击"Winova 设置…"，无消息入口）——同一 `tint` 路径，但没截图。
2. 文件管理器：`WM_APP+12`（`open_file_manager`）本机走了 `explorer.exe` 兜底（`file_manager::available()` 为假），没看到自家窗口。
3. 关闭透明效果（`glass::opaque`）与 125% / 150% DPI。

---

## ⭐ 当前状态速览（2026-12-02 01:10，菜单与设置窗口改分层窗口，透明空框消失）

用户第三次报"右键菜单先出一个透明框"。这次没再调时序，而是把结构换掉：**面板不再是"新窗口 + 合成树"，而是分层窗口的一个位图**。

**定论（别再回头试时序）**：`WS_EX_NOREDIRECTIONBITMAP` 窗口在**目标位置**的第一帧不含合成树；那一帧唯一被画出来的是 DWM 的 host backdrop（`DWMWA_USE_HOSTBACKDROPBRUSH` 的实时模糊）+ 圆角，也就是用户看到的透明框。六种时序全部残留同一帧：先等后显示 / 先显示后等 / 屏幕外等完再移入 / 2×2 预热再撑开 / cloak 到最后揭开 / 贴边 1px 平移。**只要"菜单 = 新窗口 + 合成树"，这一帧消不掉。**

**新结构**
- `apps/dock/src/layered.rs`（新）：`WS_EX_LAYERED` 窗口 + DIB。`UpdateLayeredWindow(ULW_ALPHA)` 一次交付位置、尺寸、像素、可见性 → 第一次被合成时内容就是完成品。窗口池 `thread_local! WARM`（上限 4，`warm_up(2)` 预热）。
- `apps/dock/src/backdrop.rs`（新）：玻璃自绘。打开瞬间 `BitBlt` 桌面矩形 → 缩 4× → 2 趟可分离 box blur（半径 3）→ 作为 `D2D1Bitmap` 贴进面板（`Quality::Cubic`），再叠 `glass::tint(tone, TEXT_LAYERS)`，整体圆角遮罩。不再依赖 DWM backdrop。已知退化：硬件叠加层（独占全屏游戏、全屏视频）可能拍到黑，退化为偏暗玻璃。
- `crates/muelle-canvas/src/device.rs`：新增 `paint_pixels(width, height, scale, paint) -> Result<Vec<u8>>`，D2D target bitmap 作画 → `CPU_READ|CANNOT_DRAW` 位图 → `CopyFromBitmap` → `Map(READ)` 读回 premultiplied BGRA。**别用 `CreateBitmapFromDxgiSurface`**：Direct2D 对纹理属性挑剔，统一报 `E_INVALIDARG`。
- `menu.rs` / `menu_settings.rs`：面板整体交付 → hover、键盘移动、勾选翻转、滚动**全部是重绘**（menu 的 `Panel::present`、settings 的 `refresh()`），选中条不再是一个被移动的 visual。settings 的列表用 `push_clip` 夹在 header 与 footer 之间。

**两个坑**
1. **`UpdateLayeredWindow` 只更新位图，不会让窗口可见**。设置窗口曾"画好了但屏上什么都没有"（`IsWindowVisible=false`、像素全对）。`present` 末尾必须 `ShowWindow(hwnd, SW_SHOWNA)`。
2. 面板是一个位图，**改状态后忘了调重绘 = 点了没反应**。设置窗口的滚轮最初就是这样：`ui.scroll` 改了，画面不动。

**实测**：菜单 `presented≈14–21ms`，池热后右键到可见 **6.5ms**；设置窗口打开 **≈23ms**。4ms 连拍（`G:/Coding/tmp/menu-burst3.py`、`settings-burst.py`）：菜单与设置窗口**出现的那一帧就已经完整**，没有任何"只有框"的中间帧。切换帧存于 `frame-+016.png`。

**未验证**：透明效果关闭（`transparency_enabled()==false` → `glass::opaque`）下的观感；深色主题下的玻璃浓度；125%/150% DPI。三者代码路径都对称，但没截图。

**探针坑**：桌面上下文菜单命令要投给 **`WinovaDesktop`**（类名不是 `WinovaWindow`，后者是 dock 宿主）：`PostMessageW(desktop, WM_APP+74, 48, 1)` = 打开"自定义右键菜单"。**启动后头几秒**桌面 state 还没挂上，此时投递会被静默丢弃，等几秒再投。`FindWindowW("WinovaMenu")` 会找到池里隐藏的窗口，判断"菜单开着"必须 `IsWindowVisible`。

---

## ⭐ 当前状态速览（2026-12-01 21:10，单按 Win 不再留下开始菜单）

上一节把"吞 keyup"删掉后，用户报"按文件确实会触发开始菜单，跟启动台一起打开了"——这是预料中的代价：**同一次 Win 抬起既进我们的钩子，也进 shell**，shell 把它读成一次轻点，于是开出开始菜单压在启动台上。

**不能靠吞 up 解决**（那正是上一节修掉的键盘卡死），只能事后关掉它：

- 新模块 `crates/muelle-shell/src/start_menu.rs`：**按宿主程序名认**（`StartMenuExperienceHost.exe`），不按窗口类名（类名随版本变，宿主不变；也不能用 `ShellExperienceHost`——那是共享宿主，关它会带走音量浮层）。`dismiss()` 给可见的 Start 窗口 `PostMessage(WM_CLOSE)`；`force_hide()` 是兜底 `ShowWindow(SW_HIDE)`（下一按 Win 仍能唤回）；`in_front()` 供别处判断"前台是不是开始菜单"。
- `app.rs::dismiss_start_menu()`：`open_launchpad()` 里先起一个线程，**每 60ms 轮询、最多 900ms**（开始菜单在抬起后 100~200ms 才出现，一次探测抓不到），抓到就关掉并把前台还给启动台窗口；看到关不掉就 `force_hide()`。日志落 stderr：`Start visto a <elapsed>` / `Start no apareció`。
- `launchpad.rs::close_if_armed()`：**前台是开始菜单时不关启动台**。否则开始菜单一夺焦点，启动台就按"点到别处"退场，用户最后只剩开始菜单——这就是"两个一起出现"的观感来源。
- 顺带：`launchpad::window()` 公开，`toggle()` 复用它。

**没验证到的部分**：这台机器**无法用程序打开开始菜单**（`IApplicationActivationManager` 激活 `StartMenuExperienceHost!App` 只起进程、不显菜单；本机 explorer 也起不来），又不能模拟按键（项目铁律），所以 Start 真窗口上的 `WM_CLOSE` **只能靠用户手测**。探针 `examples/start_menu_probe.rs` 可在用户开着开始菜单时直接跑：打印 `in_front` → 反复 `dismiss` → 报结果。若手测发现"关不掉"，看 stderr 里 `oculto=false` 那一行，改走 `force_hide` 或改投 `WM_SYSCOMMAND/SC_CLOSE`。

---

## ⭐ 当前状态速览（2026-12-01 21:00，Win 键卡死：不再吞 keyup）

用户报"按了 Win+S 之后，单按 S / W / E 都会触发东西"，并强调**与音频那次改动无关、这个 bug 一直都有**。现场截图坐实：单按 `E` 弹出了 Winova 的文件管理器。

真因在 `apps/dock/src/hotkeys.rs`：钩子为了"单按 Win 不弹出系统开始菜单"，把 **Win 的 KEYUP 吞掉**（`return LRESULT(1)`）。低级钩子吞掉抬起事件后，**系统和该钩子线程的键状态都停在"Win 仍按下"**：此后每个纯 `S`/`E`/`W` 都按 Win+S / Win+E / Win+W 解释——S 开搜索、E 开文件管理器、W 开系统小组件，直到用户再按一次 Win 才恢复。拷问外部探针的 `GetAsyncKeyState` 会显示 0（那是物理/进程视角），但钩子线程读到的是被污染的线程状态，所以两处都可以"看着正常"却仍然误判。

修法：**KEYUP 一律放行**（两处 `return LRESULT(1)` 删除，统一 `CallNextHookEx`），Win 单按仍 `request_launchpad()`。代价已知：单按 Win 时系统也开始菜单可能会闪一下（Launchpad 同时夺屏夺焦点）；若它抢在前头，下一步要加"检测 Start 窗口并压掉"，但那是次要问题，优先保证键盘不被卡死。

**给以后的自己**：底层钩子**永远不要吞 up 事件**。钩子无法修改事件内容，只能放行或吞掉；吞 up 必然让系统状态与物理状态分叉，症状是"单个字母变成系统快捷键"。模块头注释已写明这条。

---

## ⭐ 当前状态速览（2026-12-01 20:40，云音乐 SMTC 开关 + 暂停不丢封面）

用户 20:37 自己找到了答案：**网易云设置里有「开启SMTC（开启后播放信息同步到系统菜单栏及壁纸等第三方软件）」**。他勾上后，会话立刻出现、封面也有了。

**这一条推翻上文 20:30 节第 ③ 条的推断**：云音乐不是"被灰度实验关死"，`PH-PC-newSMTCoff` 只是与这个开关相关的分组记录，真正的开关在客户端 UI 里。以后遇到"某播放器没有会话"，**先去它的设置里找开关**，别再下"它不注册"的结论。

### 暂停丢封面（`apps/dock/src/media.rs`）
20:35 那轮为修"僵尸会话压制真实播放"，把判定写成"只有 `Status::Playing` 的会话才算权威"。副作用：用户一暂停，会话不再权威，卡片被交给回退来源，而回退来源 `art = 0` → 封面消失。
修法：判据从"会话在播"改成"**会话属于谁**"。`session_leads` 规则：
- 没有会话 → 回退；
- 有会话、回退没找到任何候选 → 会话（暂停也照用，封面留着）；
- 两边都有 → 比 `session_executable()`（`SourceAppUserModelId` → 小写文件名：桌面应用取路径尾段，包应用取 `Package_publisher!App` 的 `ZuneMusic`）与回退候选的 exe 名：**同一个程序就用会话，不同程序才让位**。
于是：暂停 = 会话（有封面）；播放器退出 = 会话主程序不再是出声者 → 回退；另开一个播放器在放 = 让位给回退。`fallback_track()` 因此改为返回 `(pid, exe, track)`。

### 图标回弹
同一根因：暂停时卡片来自回退来源，点击走的是"乐观翻转 + 2.5s 宽限"，宽限到期还没看到出声就翻回去。会话接管后点击直接 `session.command()`，图标由 `PlaybackInfoChanged` 事件驱动，不再有计时猜测。

---

## ⭐ 当前状态速览（2026-12-01 20:30，左右间距 / 按钮迟滞 / 封面的真因）

用户 20:19 三条：① 小组件离屏幕左右边缘间距不一致；② 点媒体按钮声音立刻响应但视觉严重滞后（切歌后名字作者很久才变、播放暂停图标也慢）；③ 质疑上一轮"网易云不注册 SMTC、封面拿不到"的结论，称以前 Windows 能看到封面。②③ 已改/已查明，①已修。

### ① 左右间距不等（`apps/dock/src/widgets/mod.rs`）
实测 1080p：卡片左边缘距屏左 **24px**，右边缘距屏右 **80px**。原因是 `cols` 向下取整后，剩的 56px 全丢在右侧（x 从 `left + MARGIN` 起算）。
修法：`leftover = room - (cols*side + (cols-1)*gap)`，`x = left + margin + leftover/2`。实测改后左右**各 52px**。

### ② 媒体按钮视觉滞后（`apps/dock/src/media.rs`）
真因是节奏，不是 COM：点击 → worker 被 `commands` + `events.mark(0)` 唤醒 → 发媒体键 → **回去睡满 `FALLBACK_POLL`=1200ms** 才重读窗口标题；再叠上播放器自己改写标题的延迟，切一首歌要约 2 秒才见新名字。
修法：`CHASE_FOR=2.5s` / `CHASE_POLL=150ms`——点击后 2.5 秒内按 150ms 追标题；`Control::PlayPause` 当场翻转 `playing` 并 `store`（乐观），并用 `starting` 窗口挡住"刚叫它开始、它还没出声"被误判成暂停（否则图标会弹回去）。
顺手修一个更毒的问题：**僵尸会话压过真实播放**。播放器退出后（shell 不清）会话还趴在表里，`current.is_some()` 就一直屏蔽回退读取 → 卡片显示 `silence` 而真正在放歌的云音乐被忽略。现在判定改成 `Current::is_playing()`（只有 `Status::Playing` 的会话才是权威），暂停会话不再挡住 mixer；`store(None)` 也只在确实没有会话时发生；请求分支按 `target == FALLBACK_GENERATION` 走媒体键，跟着卡片走而不是跟着会话走。

### ③ 封面拿不到的真因 —— 不是我们，也不是"云音乐不支持"
证据链（全部实测）：
1. SMTC 服务是活的：用系统「媒体播放器」放一个静音 wav，`dump_now_playing` 立刻 **1 session(s)**，`app=Microsoft.ZuneMusic…`。所以"没有 explorer ⇒ 没有媒体会话"不成立。
2. 云音乐**正在出声**（`audio_sessions` 里 `云音乐 active=true`）、进程也是刚重启的全新进程，SMTC 仍是 **0 session**。
3. 云音乐二进制里**有** SMTC：`winrt_utils.dll` 导出 `SMTCImpl::SMTCInit()`，并引用 `SystemMediaTransportControls` / `ButtonPressed`。
4. 它自己的配置里 `preload#SMTCEnable: true`，但实验分组记录（`%LOCALAPPDATA%\NetEase\CloudMusic\Library\webdb.dat`）里 **`PH-PC-newSMTCoff` `status:1`（命中）**，`createTimestamp` = 2026-03-06 10:49。即云音乐用云端灰度实验**主动关掉了自己的新 SMTC**。
结论：会话表里根本没有云音乐，Windows 自己的媒体面板同样看不到，封面无从取得。上一轮"云音乐不注册 SMTC"方向对但表述过头（没排除"因为没在播放"），这轮补上了机制与时间点。想强开只能改它的本地实验记录（需用户点头，退出云音乐再改，且可能被服务端重新下发覆盖）。

---

## ⭐ 当前状态速览（2026-12-01 20:10，快捷方式 / 英文名 / 音乐源 / 小组件网格）

用户 19:48 起连报四条：① 桌面快捷方式打不开、弹"选取应用"；② 微信显示 `Weixin`、网易云显示 `NetEase Cloud Music`（dock 与音量混音台都如此）；③ 正在播放音乐但音乐状态读不到；④ 小组件只能放在右侧 2×4 网格里。四条全部处理，120 tests passed。

### ① `.lnk` 打开成"选取应用"（`muelle-shell/src/open.rs`）
真因在注册表，不在代码逻辑：`HKCR\.lnk` → `lnkfile`，而 **`lnkfile` 根本没有 `shell\open\command`**（快捷方式不是类型关联，是 shell 自己的链接对象）。于是 `resolve()` 一路落到 `HKCR\Unknown\shell\open\command` = `%SystemRoot%\system32\OpenWith.exe "%1"` —— 就是那个"你要如何打开这个文件"。
修法：`.lnk` / `.url` / `.appref-ms` 不进关联解析，直接 `ShellExecuteExW`（`SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS`）。它在本进程里读 `IShellLink`、解相对路径、展开环境变量、按 `RunAs` 弹 UAC、也能激活 UWP 目标，全程不需要 explorer。`NO_UI` 同样重要：没有它，跟不上的链接会弹 shell 自己的错误框。
验证：`cargo run -p muelle-shell --example open_path -- "C:\Users\Administrator\Desktop\A Monitor.lnk"` → 目标 `i-menu.exe` pid 20880 起来，`OpenWith.exe` 不存在。

### ② 应用名英文（`muelle-shell/src/names.rs` + `apps.rs`）
`names::display_name` 原先取 exe 的版本资源 `FileDescription`。网易云/微信的版本资源里**就写着英文**（`cloudmusic.exe` 只有 0804 一个块，内容仍是 `NetEase Cloud Music`），所以换语言块没用。
正解是 shell 自己的名字：`shell:AppsFolder` 里这两条分别是 `网易云音乐` / `微信`。新增 `apps::names_by_executable()`：从**已有**的应用列表（内存或磁盘缓存，不触发扫描）把 `shell:AppsFolder\<exe 路径>` 的尾段当作 exe 建映射；`display_name` 优先查它，再落到 `FileDescription`。缓存为空时不缓存（列表还没读到时下次重试）。
验证：`cargo run -p muelle-shell --example names_probe -- "G:\Weixin\Weixin.exe" "D:\Program Files (x86)\Netease\CloudMusic\cloudmusic.exe"` → `微信` / `网易云音乐`。

### ③ 音乐状态读不到（`apps/dock/src/media.rs` + `audio_sessions.rs`）
`dump_now_playing` 打出来 **0 session(s)**：网易云根本不向 SMTC 注册，Windows 自己的媒体面板同样看不到它。所以补了一条**回退源**：`audio_sessions::players()` 给出所有持有音频会话的应用（exe + pid + 是否活跃），`window_title_of(pid)` 取窗口标题，`split_title` 按**最后一个** `" - "` 拆成曲名/歌手；只在没有 SMTC 会话时启用，1.2s 一次。
- 候选打分：标题带歌手（`" - "`）优先，其次是正在出声的；**不可见又没有歌手的窗口一律丢弃**（每个进程都有个 `Default IME` 窗口，最初就是被它抢了）。
- 播放器最小化仍可取到标题（先找可见窗口，找不到用隐藏的）。
- 暂停后音频会话不再 active，卡片靠 `process_alive(pid)` 留住并显示暂停图标，不会从鼠标底下消失。
- **控制按钮走媒体键**（`launcher::media_previous/play_pause/next`，`SendInput` 单个 `VK_MEDIA_*`）：这是这类播放器唯一收得到的通道。SMTC 有会话时仍走 `TryPlayAsync` 那一套。
- **封面拿不到**：播放器不提供任何封面数据，卡上只能留音符占位。这不是没实现，是没有源。

### ④ 小组件网格只占右侧两列（`apps/dock/src/widgets/mod.rs`）
`COLS = 2` 且 `grid()` 的 x 从 `screen.right - margin - width` 起算，等于把卡片钉死在右列。改成按屏幕宽度算列数（`cols = (可用宽 + gap) / pitch`，下限 `MIN_COLS = 2`），x 从左边距起算，`cell_at`/`nearest_free`/`free_cell` 全部带上 `cols`。
布局迁移：`widgets.json` 新增 `cols` 字段；旧文件没有这个字段，按"两列、右对齐"处理（`shift = 新 cols - 旧 cols`），实测 8 列后 `clock/calendar/occupancy` 平移 +6 仍停在最右两列。
验证：`widgets::tests::a_wide_grid_takes_a_card_across_the_screen`。

**待用户手测**：① 点桌面快捷方式是否直接开程序；② dock hover / 混音台里的名字是否中文；③ 音乐卡的三个按钮是否可点（含暂停后不消失）；④ 卡片拖到屏幕左侧/中间能否落位。

---

## ⭐ 当前状态速览（2026-12-01 19:40，顶部底色归位）

用户 19:27 报：导航栏那条"增强识别性的底色"应该是**所有窗口、所有图层之下，壁纸之上一层**；实际它染到了小组件，窗口拖到导航栏位置时有时也被染。已修，提交 `921cf45`。

### 真因：`set_visible` 的 insert 目标 `None` == `HWND_TOP`
`top_scrim.rs::set_visible` 用 `SetWindowPos(hwnd, None, …, SWP_NOACTIVATE)` 显示/隐藏。`None` 就是 `HWND_TOP`，而 `set_visible` 在 `place()` 里被**每次刷新**调用——底色不停爬回非 topmost 段的最顶层。`place_below(desktop)` 确实会把它塞到桌面层下面，但下一次 `place()` 又抬回去，于是"有时染有时不染"。

### 现在的层位（硬约束）
`Widget×5 > Hit > Desk > **TopScrim** > Progman(自家) > Progman(runtime)`
- `set_visible` 显示时用 `SWP_NOZORDER`，且显示前先 `restack()`；
- `restack()` 幂等：`GetWindow(scrim, GW_HWNDPREV) == 桌面层` 直接返回，否则 `SetWindowPos(scrim, Some(desk))`（落到 desk **下面**）；
- anchor 由 `place_below` 传入，不传就按类名找 `WinovaDesktop` / `WinovaDesktopHit`（菜单栏比桌面层先建）；
- `desktop.rs::reassert_now` 新增两条不变量：底色飘了就塞回 desk 下方；**壁纸宿主重新落位时以底色为参照**（`SetWindowPos(host, Some(scrim))`），否则壁纸会压在底色上把它吃掉。

### 验证手段（验"某窗口是否真的在合成里"，以后照抄）
截一张 → `ShowWindow(hwnd, 0)` 隐藏目标 → 再截一张 → 同点对比。实测把底色藏掉：**天气卡顶部区域均值 Δ=0.0**（不再染），**壁纸顶部 Δ=+7.2**（仍在染）。另：空载 `desktop.log` 0 行，6 次 PostMessage 点击后仍 0 行。

### 代价（用户明确要的）
底色在应用窗口之下 ⇒ 导航栏压在应用窗口上时**没有底色**，白字可能看不清。如果用户回头抱怨可读性，正确做法是给菜单栏**自己的窗口**加一条裁剪到栏内矩形的 backdrop，而不是把这条全屏底色抬上去。

**待用户手测**：① 拖窗口到导航栏位置，是否还会被底色染；② 小组件顶部是否还有横条色差。

---

## ⭐ 当前状态速览（2026-12-01 19:15，闪烁真因 + 托盘死图标）

用户 18:49 报两条：①「桌面图标和小组件轻微闪烁，被拖动/左键点击触发，有概率」；②「退出火绒后托盘里仍留火绒图标」。两条都已定位到真身并修好，提交 `d9434ac`（Z 序）与 `52d1c26`（托盘），118 tests passed。

### ① 闪烁 = 每次重排都在搬整条链（`desktop.rs`）

先加诊断：`reassert_now` 把每次实际移动的窗口记进 `desktop.log`，格式 `reassert: <原因列表> moved=<n> cards=<n>`。**空载 6 秒就刷出 8 行、每行 4~5 个窗口移动 + 一次 `SetRoot`** —— 全屏幕重新合成，就是肉眼看到的"轻微闪烁"。三个判定全是反的：

1. **`chain_over_apps` 方向错**：它从绘制层**往上**走。任何桌面只要开着一个窗口，应用本来就在壁纸之上，于是它每次都说"链被抬到应用之上了"→ 每次重排都 `SetWindowPos(desk, HWND_BOTTOM)`。改成**往下**走（等价 `apps_below(desk)`），并改名 `apps_under_chain`。
2. **外来 Progman 被当成应用**：`ShellAppRuntime` 有自己同类名的 `Progman`，永远在 Z 序最底。`apps_below` 因此永远答"下面有别人的窗口"→ `at_bottom` 永远假 → 每趟都沉底。新增 `shell_desktop()`：不属于本进程的 `Progman`/`WorkerW` 是壁纸家具，不算应用，两处遍历都跳过。
3. **`reseat_hit` 比错了对象、方向也反**：它拿"壁纸宿主上方那个窗口"（其实是绘制层本身）跟点击层比，永远不相等 → 每趟都动；而 `hWndInsertAfter` 的语义是**把窗口放到参数下方**，所以每趟反而把点击层塞到绘制层下面，`seat_under_hit` 再交叉回来。正确判据只有一对：**点击层紧贴绘制层之上**（`GetWindow(desk, GW_HWNDPREV) == hit`）。

**验证**：`desktop.log` 空载只剩启动时 1 行；PostMessage 八轮桌面/壳层点击后**一行都不再增加**；Z 序恒为 `卡片×N > 命中层 > 绘制层 > 自家 Progman > runtime Progman`。

### ② 托盘死图标（`muelle-shell/src/tray.rs`）

通知区只由图标**主人**告知增删改；程序退出/崩溃时什么都不发，记录就一直在——画出来、点不动。原来只在 `NIM_ADD/NIM_MODIFY` 时顺手 prune，等于"等下一个人注册才清"，对"最后一个退出的程序"无效。
- 抽出 `prune()`：窗口句柄为 0 或 `IsWindow` 为假即丢弃（句柄只在窗口活着时有意义）。
- 新增 `pub fn sweep() -> bool`：清扫并自己 `notify()`，菜单栏不需要知道这件事。
- `app.rs` 新增 `TRAY_SWEEP_TIMER = 15`（2500ms），**挂在 `self.input` 上**（`WM_TIMER` 只发给设时的那个窗口，必须和通知区状态同线程）。
- **端到端验证过**：`G:/Coding/tmp/tray-owner-probe.py` 用独立进程 `Shell_NotifyIconW` 注册图标 → 菜单栏出现 → `Stop-Process` 杀掉（不发 NIM_DELETE）→ 2.5s 内图标消失，前后截图完全一致。
- 新增被忽略测试 `tray::tests::sweep_drops_the_icon_of_a_window_that_is_gone`（`cargo test --release -p muelle-shell --lib tray -- --ignored`）。

**待用户手测**：① 拖图标 / 点左键 / 开关窗口，图标和小组件还闪不闪；② 退出火绒（或任意后台程序）后，托盘图标是否 2~3 秒内自己消失。

---

## ⭐ 上一轮速览（2026-12-01 14:12，弹窗首帧第二轮：屏幕外构建）

**用户 13:49 反馈"完全没什么变化"是对的**——13:45 那版用的是 `DWMWA_CLOAK` + `DwmFlush`，实测无效，原因见下。已改成另一套原理完全不同的做法，并提交 `585f642`。

### 为什么 cloak 那版没用（别再走这条路）
- `DwmFlush()` **在合成器空闲时立刻返回**。实测 `bind=0.7~2.2ms`，远小于一帧 16.7ms —— 它根本不等"一帧合成完成"，所以 `ShowWindow → DwmFlush → 解 cloak` 等于"立刻解 cloak"，DWM 照样先画自己的外框。
- 判断依据：`menu.log` 里 `bind` 恒为 1~2ms 就说明这次 flush 没等到东西。**`DwmFlush` 不能当"等一帧"用。**

### 现在的做法（`menu.rs::present`）
1. 建窗时 cloak，`SetRoot` 绑好树；
2. 先 `SetWindowPos` 到**虚拟屏上方**（`GetSystemMetrics(SM_YVIRTUALSCREEN) - height - 8`，多显示器也不会落到副屏），再 `ShowWindow`；
3. 忙等 `FIRST_FRAME_MS = 20ms`（循环 `DwmFlush` + `yield`），让合成器把树采走；
4. 移到目标位置，`DwmFlush`，最后解 cloak。

窗口可见的时间点因此**晚于**内容就绪的时间点，屏幕上不存在"只有外框"的那一帧。`menu_settings.rs` 走同一个 `present`。

**实测证据**（`G:/Coding/tmp/menu-first-frame2.py`，全屏 240×135 降采样连拍）：`PostMessage` 之后第一帧像素变化在 **+16~35ms**，之前屏幕上完全静止；`menu.log` 记 `present 26~30ms`、`open presented 29~41ms`。之前的空框会在 +10ms 内出现一整圈描边。

### 另外两条（同日已用日志自证）
- **选择态残留**：`MENU_CHOICE` 无条件回调 `menu_bar_menu_closed()`；实测日志 `close kind=InputPicker command=None` → `chip clear menu: selected=Some(InputLanguage)`，chip 被清。
- **再点一次又开一次**：`click()` 先读 `menu::open_kind()`；实测第二次点击日志 `picker_open=true` → `dismiss()` 且不再打开。
- 诊断行：`bar click x=… kind=… picker_open=… selected=…`、`chip clear menu: selected=…`、`close kind=… command=…`、`present …ms`。

**待用户手测**：① 三种右键菜单 + 菜单栏各面板 + 自定义右键菜单设置窗，是否还有描边空框；② 关菜单后 chip 是否消失；③ 「文A」再点一次是否关闭。若仍觉得"没变化"，先看 `%LOCALAPPDATA%\Winova\menu.log` 里有没有 `present` 行——没有就是跑到了旧进程。

---

## ⭐ 上一轮速览（2026-12-01 13:45，已作废的 cloak 方案，仅留作反面记录）

用户 13:16 手测反馈：Z 序与快捷键"没有问题了"（上一轮那批改动 `desktop.rs::chain_over_apps` / `reassert_now` 下沉、`widgets::restack_below_desktop` 只认本进程窗口、`hotkeys::install` 走 `RegisterHotKey` 拦 Win+S，**都在同一份未提交 diff 里**），只剩三条体验问题，本轮全部改代码，**待手测**。

1. **所有弹窗先出现一个"带描边的透明框"，然后内容才到**（桌面右键菜单、Dock 右键菜单、菜单栏「文A」输入法、自定义右键菜单设置窗）。
   真因：`ShowWindow` 让 DWM 立刻用**窗口自己的外框**合成一帧——圆角、`DWMWA_BORDER_COLOR` 的描边、`DWMWA_USE_HOSTBACKDROPBRUSH` 的系统底衬——而我们的 DirectComposition 树要晚 1~2 帧才到，于是先看到一个空壳。
   改法（`menu.rs`）：建窗时 `DWMWA_CLOAK=TRUE` 把窗口从合成器里藏起来；`SetRoot` + `SetWindowPos` + `ShowWindow` 之后 `DwmFlush()` 等一个合成帧，再解 cloak。**一帧内出现的就是成品**。`menu_settings.rs` 复用 `menu::cloak/reveal`，路径一致。
   附带：每次开菜单往 `%LOCALAPPDATA%\Winova\menu.log` 写一行 `open kind=… measure=… layout=… bind=…`，bind 里含那一次 flush，约 8~16ms 属于正常（为"不闪"买的单）。
2. **导航栏菜单的选择态残留 / 再点一次又开一次**（`menubar.rs`）。
   - 点桌面空白关掉「文A」输入法面板后 chip 还在：面板是被**桌面轮询**关掉的，根本没经过菜单栏。现在 `menu::MENU_CHOICE` 无论 `command` 是否为 0 都回调 `menu_bar_menu_closed()` 清 chip。
   - 同一个按钮第二次点击必须**关闭**：`click()` 里先看 `menu::open_kind()`，若开的正是自己的面板就先 `dismiss()` 且不再 `request_input_picker`（之前是直接再开一个，看起来就是"永远关不掉"）。
   - 顺带补上同类漏洞：控制中心 / 通知列表关掉时没人清 chip。新增 `CARD_CLOSED` 消息 + `menubar::note_card_closed(CHIP_QUICK_SETTINGS | CHIP_NOTIFICATIONS)`。
3. **点桌面图标附近的空白偶尔轻微闪一下**（`desktop.rs::reassert_now`）。
   真因：每次前台变化都无条件 `_target.SetRoot(&root)`，这层是全屏 layered 窗口，重绑 = 整屏重新合成 → 闪一帧。而代码自己的实测结论是「SetRoot 单独调什么也修不了，真正修好的是重排 Z 序」。
   改法：`SetRoot` 只在**真的动了**的时候做（窗口从隐藏回来、`chain_over_apps` 下沉、底部重排、`reseat_hit`、`seat_under_hit` 任一发生）——这两个函数改成返回 `bool`。真的重绑时往 `desktop.log` 记一行 `reassert: capa re-enganchada`，方便日后判断"空白图标"是否复发。

验证：release 13:44 重建重启（`winova-restart.py`，PID 8632），`cargo test --release -p winova` 118 passed，clippy 无新增告警（存量 collapsible_if / too_many_arguments 等照旧）。**未 commit。**

**待用户手测**：① 三种右键菜单 + 菜单栏各面板是否"一次到位"、没有描边空框；② 「文A」再点一次是否关闭；③ 关掉菜单后 chip 是否消失；④ 点图标附近空白是否还闪；⑤ 看 `menu.log` 里的 `bind` 数值，如果仍觉得慢我再按数据拆。

## ⭐ 上一轮速览（2026-12-01 00:58，全屏指针定案 + 最小化时 Dock 回来）

**全屏指针错位已定案**（用户 00:52："现在我试了，没什么问题了"）。真因：用户的 CS2 跑 **1280×960**、由 NVIDIA 做全屏拉伸；Alt+Tab 回来后游戏把窗口放大成桌面 1920×1080，而内部仍按 1280 换算 → 落点 = 真实位置 × (1280/1920)，**偏左三分之一**。

- 有效手段（第八轮）：**先改窗口尺寸，改得动才改显示模式**，模式、窗口、客户区三者都等于目标才算成功；任一步失败就全部还原（宁可保留错位，也不留"1920 窗口里画 1280 内容"的半截画面——用户实测过一次，画面错乱重叠）。**别再反过来先改分辨率。**
- 目标模式取 `App::game_mode`（游戏在前台且当前模式 ≠ 桌面登记模式时记录）；没有记录才退回 `bounce_display_mode()` 往返。
- 触发：游戏离开过屏幕（`away`）后再回前台且非最小化 → `repair_now()` 起独立线程 sleep 450ms → 复查仍在前面才动手。
- **修复路径绝不能再挂 UI 定时器**：`FULLSCREEN_TIMER` 会被同函数末尾的 3s 轮询用同一个 id 覆盖，前六轮"一次都没执行"（日志里 0 条修复记录）就是它。

**本轮（第九轮）：把"游戏最小化时 Dock 也消失"这个代价撤掉。**
- `update_fullscreen()` 的 `fullscreen` 由 `player.is_some()` 改为 `in_front = player == Some(front) && !tracker::is_iconic(front)`：游戏**只在前台**才让位；最小化或 Alt+Tab 到桌面时 Dock / 菜单栏 / 小组件正常显示。
- 其它全屏来源仍由 `tracker::foreground_is_fullscreen()` 兜底；`quiet && self.fullscreen` 保留，修复黑屏期间不会把 Dock 弹回游戏上面。
- 回归风险：游戏从最小化恢复的那一瞬，让位与它申请独占全屏存在竞态；万一降级，`repair_now` 会黑一下修回来。
- release 00:56 重建重启，`cargo test --release -p winova` 118 passed；`cs2.exe` 运行中实测 `WinovaWindow` / `WinovaMenuBar` / `WinovaWidget` 全部 `visible=True`。未 commit。

**待办（用户 12:00 明确要求，先放着）**：现在这套是"改窗口 + 改模式，兜不住就黑一下"。能用，但不优雅——代价是每次切回可能闪一次黑屏。用户要以后再找一个**更好的办法**，本轮不追。**当前实现保留作兜底，别为了"优雅"删掉。**

已知无效或更差的路（别再走一遍）：
- 只 `SetWindowPos` 改窗口尺寸 → 游戏把缓存的尺寸写回去，无效；
- 只 `SW_MINIMIZE + SW_RESTORE` → 游戏连交换链状态一起写回，无效；
- 只改显示模式、不改窗口 → 留下"1920 窗口里画 1280"的错乱画面（用户实测踩过，禁止）；
- 只改窗口、不改模式 → 窗口缩了，画面仍按桌面尺寸铺，同样错。

剩下没验证过的方向：**让游戏自己重新拿独占全屏**（消除导致它降级的原因），而不是事后纠正。第三轮只验证了"外壳全程让位"能让指针不再出错，但没验证"让位是否足以让它不降级"——这两件事不是一回事，值得单独查一次。

## ⭐ 上一轮速览（2026-12-01 00:05，第五轮：触发时机与修复预算；结论已被第八轮取代）

**第四轮结论**：模式往返这个手段**有效**（用户 00:00 反馈"你那个黑屏修复好像是可以的"），但两个体验问题：
1. **只生效一次**：`repairs` 只在 `game_window()` 消失时才清零，等于"每个游戏进程一辈子只修一次"，第一次修好后再 Alt+Tab 就不管了（用户："我刚刚就试了一次，生效了，后面都不生效"）。
2. **要等 1~2 秒**：窗口错配得持续 `REPAIR_AFTER`(1.2s) 才动手，用户被迫"别急着点鼠标"，这本身就是 bug。
3. 顺带发现：错配往往**只存在零点几秒**——游戏先以桌面尺寸恢复、再自己缩回游戏分辨率，所以几何判定（超过 1.2s 才认）根本抓不到，`fullscreen.log` 里只有全屏状态行、没有修复行就是证据。

**本轮改法（全在 `app.rs` + 新增 `tracker::is_iconic()`）**：
- **事件触发**：`WM_DISPLAYCHANGE` 置 `mode_changed = true` 并**当场**调 `update_fullscreen()`（不再等 3s 轮询/120ms 刷新）。判定条件：游戏窗口在前台且非最小化 + 先前离开过（`away`）+ 这次模式变了 → `repair_now()`。游戏启动那次不修（那时 `away` 还没置过）。
- **`repair_now()`**：预算检查 + 起线程（先 `REPAIR_SETTLE` 200ms 让游戏自己那次切换落定，再 `tracker::bounce_display_mode()`），日志两类都写。
- **预算按"每次切回"重置**：看到游戏不在前台/最小化就把 `repairs` 清零（`away = Some(player)`），所以每个 Alt+Tab 回来都有自己的那一次修复。
- **防自我循环**：修完 `settled = now + REPAIR_QUIET(2s)`，这段时间不认"离开/回来"，免得黑闪导致游戏短暂失焦被当成一次新的切回。另外 `away` 被清、`repairs=1`，一次切回最多闪一次。
- 旧的几何判定保留成 `repair_wrong_size()`（慢路径，`REPAIR_AFTER` 1.2s），只当兜底。

**未验证**：连续多次 Alt+Tab 是否每次都修好。日志 `%LOCALAPPDATA%\Winova\fullscreen.log`（旧档留在 `fullscreen.prev.log`）。

## ⭐ 上一轮速览（2026-11-30 23:52，第四轮：显示模式往返）

**第三轮的"最小化 + 恢复"实测无效**（用户 23:38 反馈"还是偏的"）：游戏会把自己缓存的尺寸/交换链状态再写回去，外部让它重走一遍 restore 解决不了。

**本轮改法**：把"玩家在游戏里手动切一次分辨率再切回来"这件事搬到系统层。
- 新增 `tracker::bounce_display_mode()`：`EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)` 记下当前完整模式 → `detour_mode()` 挑一个**分辨率不同、尽量同宽高比、面积最接近**（低于 800×600 不要）的模式切过去 → 停 200ms 让游戏真正看到这次 mode 生效 → 切回原模式（最多重试 3 次，每次间隔 150ms）。全程 `CDS_FULLSCREEN`，**不写注册表**，崩溃也不会留下怪分辨率；切回失败则退回"系统登记的桌面模式"兜底。
- `repair_fullscreen()` 只负责判定（前台、0,0 起、宽高都 ≥ 当前模式且 ≠ 当前模式、持续 1.2s），判定成立就把 `bounce_display_mode()` 丢到**独立线程**跑（切换会阻塞几百毫秒，不能让 UI 线程停摆）。每窗口每模式仍只做 1 次（`REPAIR_TRIES`）。
- `repairs` 的复位条件从 `!fullscreen` 改成 `game_window().is_none()`：往返过程中模式/窗口会瞬时变化导致 `fullscreen` 抖一下，按旧条件会把计数清零而重复黑屏。
- **诊断**：`%LOCALAPPDATA%\Winova\fullscreen.log`（`trace_fullscreen()`），每行 `毫秒时间戳 + 内容`，记 `pantalla completa true/false (primer plano hwnd, modo, ventana)` 和 `ventana ... sobre modo ...: se pasa la pantalla...` / `modo devuelto: true|false`。GUI 子系统 stderr 会丢，正常启动也能留证。
- **代价**：修一次闪一次黑（约 0.3–0.6s），一次游戏实例最多一次。若真机仍偏，说明游戏对 WM_DISPLAYCHANGE 不重建指针映射，那就只剩"游戏侧设置（改成无边框全屏 / 游戏内切一次分辨率）"能解，外壳侧无解。

## ⭐ 上一轮速览（2026-11-30 23:33，第三轮：全程让位）

**现象**：Winova 在跑时，CS2 全屏 → Alt+Tab 回桌面 → 再切回游戏，游戏内菜单的鼠标指针比实际位置偏左；关掉 Winova 也不恢复，**必须重开游戏**。准星/视角正常，只有游戏自绘指针错位。

**证据**（`G:/Coding/tmp/cslog2.txt`，20ms 采样）：
```
22:49:37  进全屏   rect=(0,0,1280,960)  mode 1920x1080 → 1280x960   ← 正常
23:00:00  Alt+Tab 回来 rect=(0,0,1920,1080)  mode=1920x1080          ← 窗口被还原成桌面尺寸
23:00:00  同一秒  mode 切到 1280x960，窗口**没有**跟着缩回 1280      ← 错配成立
```
**机制**：窗口宽 1920、实际显示 1280（比值 1.5），游戏按窗口尺寸换算指针坐标 → 指针落在真实位置的 2/3 处（偏左）。这个错配写进游戏进程，只有重开游戏才重建。

**已经改的**（三轮，结论以第三轮为准）：
1. 22:35 轮：全屏窗口**不关 DWM 过渡、不注册 Dock 缩略图、不参与 genie 飞行**（`tracker::is_display_sized()`：窗口边长等于任一显示分辨率即判全屏）；`launcher::activate()` 改成**先 `SW_RESTORE` 等非最小化、再设前台**。**实测仍未修好**。
2. 23:12 轮：`App::heal_fullscreen()` 在前台窗口"铺满主屏且 rect ≠ 模式尺寸"时 `SetWindowPos` 拉回模式尺寸。**实测仍未修好** —— 游戏会把自己的窗口尺寸再设回去，外部改尺寸对它无效。这段已删。
3. 23:33 轮（**当前**）：方向改了 —— 不是"我们对游戏窗口写了什么"，而是**游戏失焦那一刻我们收回了 Dock/菜单栏（TOPMOST、覆盖屏幕），游戏在同一刻重新申请独占全屏**，Windows 判定"上面还有窗口"→ 降级成合成路径：窗口停在桌面尺寸、显示模式切成游戏分辨率、指针按窗口尺寸换算。
   - 带句柄的时间线（`G:/Coding/tmp/cslog3.txt`）为证：23:20:52 主窗口恢复成 1920×1080 时 `WinovaMenuBar@0,0 1920x28 TOPMOST` 还在；同一秒 mode→1280，游戏另建 `hwnd=189532762 rect=(0,0,1280,960) vis=False` 的**隐藏**弹窗（= 独占全屏没拿到），主窗口从此再没缩回 1280；MenuBar 23:20:53 才消失，晚于这次尝试。
   - 改法：`tracker::display_sizes()/display_sized_rect()/resting_rect()`（一次枚举全部模式；最小化窗口用 `GetWindowPlacement().rcNormalPosition`，`GetWindowRect` 那时是 -32000）+ `App::game_window()`；`update_fullscreen` 里 `fullscreen = game_window().is_some() || foreground_is_fullscreen`——**只要这个窗口存在就全程让位，不等它失焦**（等就永远是竞态）。`display_sized()` 改用 resting_rect，缩略图/genie 豁免才真正生效。
   - 原来的 `heal_fullscreen` 换成 `repair_fullscreen`：窗口在前台、0,0 起、比模式大且不等于模式、持续 1.2s → `ShowWindow(SW_MINIMIZE)+SW_RESTORE` 让游戏自己重走一遍全屏（每窗口每模式 1 次）。
   - **代价**：游戏在后台最小化时 Dock/菜单栏也不回来，直到退出游戏或切成窗口模式。嫌太狠可改成"游戏不在前台时 Dock 可见但踢出 TOPMOST"（`place()` 里写死 `HWND_TOPMOST`，要做就得给 `place_windows` 加参数）。
   - **未验证**：CS2 真机。若仍偏，说明挡住它的不是可见的 TOPMOST 窗口，下一步只剩"显示模式往返"（会黑屏一下）这一条。回退点：把 `let fullscreen = player.is_some() || ...` 里的 `player.is_some() ||` 去掉即回到旧行为。
4. 顺带（Launchpad，与指针问题无关）：连翻 `EDGE_REPEAT` 190→**320ms**；点应用动画改**整块往右下平移 5% 屏宽 / 4% 屏高 + 放大 1.05 + 渐隐**（不再以右下角为锚点放大）；点击改为**先把启动台淡出并 `HWND_NOTOPMOST`，再 `ShellExecuteEx`**，且不再把前台还给点击前的窗口。

---

## ⭐ 上一轮速览（2026-11-30 20:48，Launchpad 二轮修复）

**最新提交仍是 `9a12bc6`**；工作区 13 改 + 4 新增未提交（**别擅自 commit，先问用户**）。release 20:43 重建并已重启，`cargo test --release -p winova` **118 passed / 0 failed**，launchpad.rs 只有 4 条存量 clippy 告警（`&c` ×2、`collapsible_if`、`filter_map`，都不是本轮引入）。⚠️ 本轮对 `launchpad.rs` 跑过 `rustfmt`，文件有约 1200 行**纯格式化重排**（该文件原不符合 rustfmt 风格），看 diff 时注意分辨。

### 1. 快速切页卡顿 —— 根因是"每滚一格就重排整屏"
上一轮修的是空闲分支 `last_frame`（顿一下再滑）；本轮用户反馈"慢切不卡、快切才卡"。真因：`step_page()` 每翻一页都调 `layout_grid()`，那是 246 个图块各 1 次 `SetIsVisible` + 每项 2 次 `SetOffset` + `layout_dots()` 里 `RemoveAll` 后重建整套圆点几何/画刷。快速滚轮一帧内会到好几格（`MESSAGES_PER_FRAME=48` 会一次性排空），于是 3~4 次全屏重排叠在一帧里 → 掉帧。
- **改法**：页面层本来就把所有页并排布好，翻页只是 `slide.target` 变化。`step_page` 现在只做 `page/slide.target/selected` + `restyle_dots()` + `selection_hit()`，**不再 `layout_grid`**。
- 圆点改为**缓存复用**：`dot_nodes: Vec<ContainerVisual>` + `dot_pages`，形状只建一次（按选中尺寸 10px），未选中用 `SetScale(0.7)` + `SetOpacity(0.68)` 表示，翻页只改这两个属性。
- 实测（`WINOVA_PAD_PROBE=1`，240Hz）：单次翻页 90 帧 / 最大 5.4ms / 中位 4.2ms；连灌 20 个滚轮消息 85 帧 / 最大 6.2ms / **over20=0**。修前每格约 700 次 COM 调用、3ms 起，四格叠一帧就是 12ms+。

### 2. 文件夹拖出：停留即"交还主界面"，松手落在原地
原来把图标拖出文件夹到左右空区，松手 → `remove_from_folder()` → 文件夹视图直接关掉，图标回到扫描顺序（于是跑到最后一页）。
- **新行为**：在打开文件夹里拖动图标，指针停在**文件夹自身图标区左右之外**（`beside_folder()`：x < 第一列或 x > 最后一列右缘）满 `EDGE_DWELL = 360ms`，**文件夹视图自动让位**（`detach_from_folder()`：数据里摘掉、必要时溶解、缩放到主网格），图标仍捏在手里、带落点环，之后随便找位置松手即落位。
- 快速拖出（不到 360ms）就松手也**落在指针处**，不再回末尾：`detach_from_folder` 用 `main_slot_at()`（越界就夹到最近格子）决定插入点。
- 落点环：自由摆放的拖拽用 `mark_free_drop()`（永不消失、始终指最近格子）；编辑模式的 `mark_drop()` 保留"掉网格外=回原位"的旧语义。
- `Drag.free` 标记这次拖拽是"从文件夹拿出来的一次性摆放"，松手后 `commit_arrange(.., free=true)` 直接落位，**不会把整个启动台留在编辑模式**。

### 3. 文件夹新建/溶解后跑到最后一页 —— 排列表没跟着改
根因：`launchpad.json` 的 `order` 只认它见过的 id/文件夹名，新建文件夹、或被取消后释放出来的应用都不在表里，`arrange_items()` 一律追加到末尾。
- 新增 `current_slots()`（当前屏幕顺序 → 稳定键）、`repair_slots(&mut slots, &before, moving)`（**溶解的文件夹在原地被它的成员替代**，`moving` 是用户正拖着的那一个，跳过以免重复入表）、`adopt_slots()`。
- `group_apps()`：新文件夹插在**两个图标里靠前那个的位置**；`add_to_folder()`：应用从列表移除，文件夹不动；`detach_from_folder()`：应用插到指针处，文件夹原地不动或原地溶解。
- `fresh_folder_name()`：新文件夹名自动去重（`文件夹 2/3/…`）——`order` 按名字认文件夹，同名会串位。
- 实测：拖出 Photoshop → 它落在第 1 页第 7 格（原先会到最后）；双应用文件夹拖走一个 → 另一个**接替文件夹原来的格子**；拖两图标新建文件夹 → 出现在两者靠前的位置。

### 4. 编辑模式边缘翻页不再"苛刻"
- `ARRANGE_EDGE` 90 → **150px**，并用 `edge_dir()` 里的 `margin = x0 - 半个图标` 夹住（窄屏时不会盖到第一列）。
- `EDGE_REPEAT` 780 → **190ms**：第一页仍要停 `EDGE_DWELL = 360ms`（区分"路过"和"我要翻"），**之后连续翻页不再等那一下**，约等于一页滑完就接下一页。
- 实测：编辑模式捏住图标停在右边缘 1.6s，从第 1 页连翻到第 4 页（末页），✕ 徽标与"拖动图标调整位置，点空白处完成"提示都在。

### 5. 点应用改成 macOS 式"整体往右下放大 + 渐隐"
- `activate(App)` 不再 `closing=true` 直接淡出，改为 `launch: Spring` 0→1（`LAUNCH_OMEGA = 22`，约 270ms），`apply()` 里 `scale = (0.96+0.04*appear) * (1 + LAUNCH_GROW*out)`，`LAUNCH_GROW = 0.14`，`root.SetCenterPoint(w, h)`（右下角为锚点），`opacity = appear * (1 - out)`。
- `close_if_armed()`：`launching` 期间吞掉失活/失焦——应用启动会抢前台，原逻辑会把它当"点了别处"提前关掉动画。
- 连拍验证（`G:/Coding/tmp/pad_burst3.py`，后台 BitBlt 线程 + PostMessage 点击）：第 5 帧可见整块放大、半透明、右下角最完整。

### 未验证 / 待用户手测
- 真机手感：快速滚轮/触控板连续翻页是否真的顺了；从文件夹拖出的 360ms 等待是否合适（`EDGE_DWELL` 可调）；190ms 连翻是否太快。
- 点应用动画只在"3D 查看器"上抓过帧（**注意：CPU-Z 会弹 UAC，别拿它做启动探针**，本轮误触发过一次）。
- 探针脚本：`G:/Coding/tmp/pad_burst3.py`（连拍）、`shot.py`、`pad_probe2.py`（列窗口）、`pad_state.py`。

---

## ⭐ 当前状态速览（2026-11-30 20:05，换号交接点）

**最新提交仍是 `9a12bc6`**；工作区 **13 改 + 4 新增未提交**，release 已重建（19:59），`cargo test --release -p winova` **118 passed / 0 failed**（20:05 实跑）。**别擅自 commit，先问用户。**

### 未提交清单
- M `AGENTS.md`、`HANDOFF.md`、`apps/dock/src/app.rs`、`desktop.rs`、`flight.rs`、`gfx.rs`、`launchpad.rs`、`strings.rs`、`widgets/mod.rs`、`crates/muelle-shell/src/apps.rs`、`open.rs`、`system.rs`、`docs/roadmap-solo-shell.md`
- ?? `crates/muelle-shell/examples/`、`docs/extensions.md`、`sample/icon-layout.ai`、`sample/winova-dock.png`

### 本轮（19:45 → 20:05）改动，都在 `launchpad.rs` + `strings.rs`
- **去掉底部独立「编辑」按钮**（用户嫌廉价）：删掉 `edit_chip` / `edit_box` / `edit_label` / `layout_edit_chip()` 及其文案 `launchpad_done`。保留 `launchpad_edit` / 新增 `launchpad_arrange`。
- **编辑模式三个入口**：①右键图标 → 两行菜单第一行「排列图标」（`Row 0 arranges, row 1 hides`，破坏项在底部）；②右键空白处直接进；③长按图标 `HOLD_TO_ARRANGE = 430ms`（`ARRANGE_TIMER` 每 60ms 轮询，`press_at` 计时）。
- **点空白处只退出编辑态、不关启动台**（原来会连启动台一起关）。
- **边缘自动翻页**：`edge_page()`（抽取自原定时器内联逻辑），指针在左右 `ARRANGE_EDGE = 90px` 内持续翻页；带 sticky 迟滞（`ARRANGE_EDGE + EDGE_RELEASE`，防止指针压线时反复翻）；两侧小箭头提示 `edge_cues`（`EDGE_CUE_SIDE = 34`）。`step_page()` 改返回 `bool` 表示是否真翻页。
- **翻页跟手的坑**：翻页后只给 `drag.root_offset.X ± 屏宽`，**不能再改 `start_x`**（改了图标会飞到手外）；`arrange_slot()` / 选中环的落点换算要按**当前页 + 已翻页数**算（`visible_page()` / `grid_shift()`），不能拿动画中的 `slide.target`。

### 验证与待用户手测
- 探针验证（全程 PostMessage，没碰用户鼠标）：右键菜单→排列图标能进编辑（✕ 徽标 + 底部提示截图确认）；边缘箭头提示截图确认；点空白只退编辑态截图确认。
- **未验证**：长按 430ms 入口（定时器探针投递方式抓不到稳定生命周期）、翻页后图标跟手的最终手感 —— 需用户自己拖一下。右键菜单两行的实际显示已放大截图确认。
- 探针脚本在 `G:/Coding/tmp/`：`pad_open_hold.py`、`pad_hold.py`、`pad_timer.py`、`shot.py`；日志 `WINOVA_PAD_PROBE=1` → stderr。
- 19:45 节所述左下角「编辑」按钮**已被本节推翻**，只作历史背景。

---

## ⭐ 当前状态速览（2026-11-30 19:45，Launchpad 编辑模式）

**新增两件事**（都在 `apps/dock/src/launchpad.rs`，`strings.rs` 补 3 条文案），release 已重建重启，`cargo test --release -p winova` **118 passed**，新代码 clippy 零告警（存量告警在 hud.rs / 旧 launchpad 代码里）。**未 commit。**

### 1. 切页卡顿 —— 已修（真 bug）
`run()` 的模态循环在空闲时阻塞在 `GetMessageW`，**没有重置 `last_frame`**；下一次翻页的第一帧拿到的 dt 是整个空闲时长（被 `min(0.05)` 截到 50ms），弹簧一步就跑完约三分之一屏宽 → 肉眼看是"顿一下再滑"。修法：空闲分支处理完消息后 `self.last_frame = Instant::now()`。
- 实测（`WINOVA_PAD_PROBE=1`，stderr 落文件）：翻页 74~75 帧、最大 5.2ms、中位 4.1ms、**零丢帧**（显示器 240Hz，4.1ms 正好一个垂直同步）。
- `SLIDE_OMEGA = 34` 没动（用户拍板的观感类数值不擅自改）。若仍嫌快，改这一个常量即可。

### 2. 编辑模式（用户点名要的形态）
左下角「编辑」按钮（与右下「已隐藏：N」对称，`layout_edit_chip`），点开进入整理；长按图标 0.43s 也能进（`HOLD_TO_ARRANGE` + `ARRANGE_TIMER`）。进入后：
- **每个图标右上角出现 ✕**（`Tile.badge`，深色圆 + `×` 字形；首次进入才创建，`badges_ready` 标记，普通使用不付这份开销），点它 = `hide_app()`。
- **拖动任意图块自由换位**：`follow_pointer()` 跟手，`arrange_slot()` 算落点（半格余量，超出网格算脱手回原位），`place_ring()` 把 hover 环停在落点当预览（复用 `selection`，不新增视觉）。
- **边缘翻页**：指针停在左右 90px 内，`ARRANGE_TIMER` 每 60ms 翻一页，并把 `root_offset.X ± 屏宽`，图块才不会随旧页飞走。
- 退出：点「完成」/ 点空白 / Esc；退出后普通点击才重新是"启动"。
- **落点写盘**：`launchpad.json` 新增 `order: Vec<OrderSlot>`（`App{id}` / `Folder{name}`，按 id 与文件夹名做键，index 每次扫描都会变所以不能存 index）。`grid_items()` 之后走 `arrange_items()` 覆盖排序，没见过的（新装、新建文件夹）追加到末尾，查不到的 id 跳过。**重启后顺序保留（已实测）。**
- **坑**：`commit_arrange` 必须无条件 `layout_grid()`，否则"落回原位"的拖拽会把图块留在半空。掉到网格外 = `arrange_slot` 返回 None = 回原位。

**刻意的取舍**：编辑模式里"拖到另一个图标上"= **插入换位**；**建文件夹仍然只能在非编辑模式下**把图标拖到图标上（原逻辑没动）。同一手势不能既建文件夹又插入，会歧义。若用户要"停 0.6 秒吸附成文件夹"，在 `commit_arrange` 里按停留时长分流即可。
**未做**：右键菜单的「从 Launchpad 隐藏」还在（快捷入口，用户还没说要删）；文件夹本身没有 ✕（不能隐藏文件夹）；隐藏应用后再换位，被隐藏项在 `order` 里会丢（它们不在 `filtered` 里），恢复后落到末尾。

---

## ⭐ 当前状态速览（2026-11-30 19:20，Q1/Q2 收工点）

**最新提交仍是 `9a12bc6`**；工作区在 14:39 那 9 改 + 2 新增之外，本轮再动 `apps/dock/src/desktop.rs`、`apps/dock/src/widgets/mod.rs`、`apps/dock/src/launchpad.rs`、`crates/muelle-shell/src/apps.rs`。release 已重建并重启（19:15），`cargo test --release -p winova` **118 passed**，改动文件 clippy 零告警。**仍未 commit，先问用户。**

### Q1 桌面选择框框住小组件时闪烁 —— 用户已确认修好
两个独立原因，都改了：
1. **拖拽期间重排整屏**：点空白开始框选会 `build_selection()` → `reassert()`，之后 600ms 内每 32ms 补一次（约 18 次 `SetRoot` 全屏重绘），小组件是独立窗口，重叠区被反复重新合成 → 闪。现在拖拽激活期间 `settle_reassert` 直接跳过，点空白也不重建选择层。诊断开关 `WINOVA_BAND_DIAG=1` 写 `%LOCALAPPDATA%\Winova\band.log`，字段 `reasserts` 应为 0。
2. **卡片 Z 序不稳**：`CARD×5 > HIT（点击层）> DESK` 才是对的，之前 DESK 会插在中间、某张卡掉到 DESK 下面，于是"选择框盖住哪张卡"每次都不一样。三处原因：卡片创建锚在桌面层**下面**、`restack` 把"点击层上方窗口"当锚而那个窗口可能就是自己（自己插自己=没动）、`reseat_hit` 可能把点击层推到桌面层下面。已改：锚点取点击层上方 + 处理自引用（`widgets/mod.rs`），`desktop.rs` 新增 `seat_under_hit()` 强制点击层紧贴桌面层之上。
   - **结论**：选择框恒在卡片**下面**是设计正确行为（卡片是桌面之上的独立窗口），不是 bug。

### Q2 Launchpad 应用重复 / 质量差 —— 已改，用户待目视
根因三条，都有硬数据（改前 314 条）：
- **中英各一份 37 条**：Start Menu 物理 `.lnk` 全盘扫描是**多余的**。`shell:AppsFolder` 本身就是"所有应用"，且 Windows 已把英文重复项标记为隐藏；先扫 `.lnk` 抢占了名字，反把干净那份挡掉（`Task Manager` vs `任务管理器`）。
- **带版本号 7 条 + 卸载器冒充应用 9 条 + Runtime 残留 3 条**：注册表 `Uninstall` 那一路按 `DisplayName` 去重、没有身份概念。`DisplayIcon` 常指向 `unins000.exe` / `Uninstall.exe` / `Remove.exe`，点下去是弹卸载。
- 黑名单漏网：`Un-install`（连字符不归一）、`解除安装`（CJK 只列了"卸载"）。

改法（`crates/muelle-shell/src/apps.rs`）：
- **`shell:AppsFolder` 作唯一主源**，`collect_packaged` 顺带取出每项背后的真实 exe（`SIGDN_DESKTOPABSOLUTEPARSING` → `.lnk` 用 `pins::link_target` 解析）做跨源身份。
- **注册表只做兜底**，三道闸：`DisplayIcon` 指向卸载器/安装器**直接丢**；`Package Cache` / `Windows\Installer\{GUID}` / `ARPPRODUCTICON` 路径丢；`compare_key()` 剥掉尾部括号与**带点**的版本号后撞名就丢（`2024` 这种纯四位年份**不剥**，否则 "Adobe After Effects 2024" 会被误并）。
- 新增 `is_document()`：目标是 `.txt/.chm/.pdf/.htm` 等文档的条目丢掉（`Rar.txt`、`WhatsNew.txt`）。`junk_name` 补 `解除安装`/`移除`/连字符归一。
- **迁移**（换 id 不能让人丢东西）：`load_folders` 在 id 查不到时按 `.lnk` 文件名回退匹配 tile 名（保住了用户手建的「Adobe」5 项）；`visible()` 对旧 `.lnk` 隐藏记录按名字回退（保住 57 条隐藏）。
- **系统工具文件夹**：`launchpad.json` 加 `seeded` 标记，首次把 `is_system_tool` 的 **27** 项折进「系统工具」文件夹（已落盘：Adobe 5 + 系统工具 27）。删掉不会再生。`is_system_tool` 同时扩到 40+ 中英名并 `pub`。

**实测：314 → 199 条**（含 27 工具），文档/卸载器/版本号/中英重复全部清零；ODBC 32/64 位这种真·两项没被误并。
**未验证**：点开「系统工具」文件夹的**内部**视觉没人工看过——打开文件夹的探针点击会被"点外部关闭"吃掉（那条判定读真实光标，禁止 `SetCursorPos`）。用户自己点一下即可。

---

## ⭐ 当前状态速览（2026-11-30 14:39，换号交接点）

**最新提交 `9a12bc6`**（打开链路/接管顺序/退出交还）。工作区 **9 改 + 2 新增未提交**，release 二进制已构建并重启验证；**未跑本轮 test/clippy、未 commit，别擅自提交，先问用户**。

### 未提交清单
- M `apps/dock/src/app.rs`（genie 诊断打点 + 前台判定放宽）、`desktop.rs`（桌面 Z 序重排）、`flight.rs`（分层窗口 alpha 修复 + 诊断）、`widgets/mod.rs`（只在必要时 restack）、`gfx.rs` / `crates/muelle-shell/src/system.rs`（**11-25 老账，按用户指示一直没提交**）
- M `crates/muelle-shell/src/open.rs`（+175：UWP `DelegateExecute` 委托 + 属性包实现）
- M `AGENTS.md`、`docs/roadmap-solo-shell.md`；?? `docs/extensions.md`（427 行）、`crates/muelle-shell/examples/`（`delegate_probe.rs`、`open_path.rs` 探针）

### 本轮已修并验证（用户已手测确认的打 ✅）
1. ✅ **图片打不开**：打包应用（照片/媒体播放器）注册表写的是 `DelegateExecute` 委托，不是命令行。原 `ActivateForFile` 一律返回 `0x80270254`。真解法 = `CoCreateInstance(CLSID)` + `IInitializeCommand::Initialize(name, IPropertyBag)`，属性包来自 verb 键下的注册表值（PackageId / ContractId / DesktopAppXActivateOptions），再 `IExecuteCommand::SetSelectedItem` + `Execute()`。png/jpg/txt/mp4 全部实测可开；桌面双击和 Fileman 双击走同一函数。**已在 `open.rs` 落地**。
2. ✅ **最小化 genie 无动画**：`flight.rs::create_window` 建的是 `WS_EX_LAYERED` 窗口但从未调 `SetLayeredWindowAttributes`，alpha 默认 0 → 整块画布和替身全透明。补 `SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)` 后正常（`desktop.rs:604`、`desktop_icons.rs:466` 早有这步，只 flight.rs 漏）。用户手测确认。另放宽 `app.rs` 的“前台变了就取消飞行”：把 `Winova*`/`Progman` 视为无前台（原逻辑下最小化后前台落到自家桌面，第一帧就被自己取消）。
3. ✅ **桌面点击闪 + 小组件消失**：`reassert_now` 的“桌面在底部”判定被 ShellAppRuntime 自建的 Progman 破坏 → 每帧重排。改判“下面有无应用窗口”，Z 序已验证 `WinovaDesktop → WinovaWidget → WinovaDesktopHit → Progman`，用户确认不闪、小组件回来了。
4. ✅ **Alt+Tab 界面**：ShellAppRuntime 顺带带起 Win11 切换器，属正常，不是 explorer 被拉起。
5. ✅ **Fileman 打不开**：`winova-fileman.exe` 一直是 11-29 旧二进制，没编进新逻辑。已随 `-p winova -p winova-fileman` 一起重建（13:40）。**用户还没在 Fileman 里手测双击图片**，这是待确认项。

### 临时诊断（确认后可删，不删不影响使用）
`app.rs::trace_genie`（已改 `pub(crate)`）写 `%LOCALAPPDATA%\Winova\genie.log`，`flight.rs` 里 take_off / 捕获失败 / 取消三处打点。用户说动画是好的，**下次可清理**。探针脚本 `G:/Coding/tmp/genie-burst.py` 用 PostMessage SC_MINIMIZE + 连拍抓帧（不在仓库）。

### 扩展生态（E0，只写文档，**代码一行未动**）
- `AGENTS.md` §2.4 + §5 第 4 条硬约束：扩展/第三方 widget **必须跑独立进程**，主进程只合成调度，禁止 LoadLibrary 扩展 DLL。
- `docs/extensions.md` v0 草案，427 行 13 节；`roadmap` P8（E0–E4）；待办 Task #1–#7。
- 已定：源码公开=上架前提（只交二进制不许进 index）；信任标记两级（已扫描 / 已审阅，中性文字，**绿盾只给官方 + 官方仔细审查过的**——用户 14:39 刚改，文档里还写着"只给官方"，**待改**）；审核 = 自动扫描 100% + AI 读源码分层（首次/新增权限/diff 大/热门/被 flag）+ 用户抽检；`--ext-scan` 自动扫描器；只做目录不做商店、不分成不碰钱；官方付费必须显式标"官方·付费"，禁止偷偷赚。
- **两个待拍板**：赞助入口位置（建议"设置→关于"+"首次开启扩展系统"弹窗各一）；扩展显示名要不要开中文（`name.zh-CN` 已留位）。

### 全覆盖缺口第一层探针（14:40，只读，未杀 explorer / 未改注册表）
探针 `G:/Coding/tmp/shellex-inventory.py`、`explore-probe.py`（不在仓库）。
- **右键扩展**：注册 44 项 / DLL 存在 37 / 死条目 7 / 第三方 19（Adobe CoreSync、NVIDIA 桌面、夸克 ×4、WinRAR ×2、WPS ×6）。**Fileman 完全不加载系统 shellex，菜单自己画** → 第三方右键项在 Fileman 里一个都没有，与 explorer 无关，属功能缺口。桌面走 `IContextMenu3`，第三方项应能出，待真人确认。
- **`explore` verb 是漏的**：`Folder\shell\explore\command` 在 HKLM 和 HKCU 都没有值（系统硬编码在 explorer.exe 里）；实测 `ShellExecuteW(NULL,"explore",...)` 真拉起 `CabinetWClass` 窗口。改注册表堵不住，只能 IFEO 或 shadow 杀；触发面窄（右键"在新窗口中打开"、部分老安装器），倾向先记着不动。
- **内存（并存模式无法归因）**：winova 主 32–43 MB WS / 190 MB private + 两 guard ≈ 197 MB private；explorer 侧 840 MB WS（explorer 398 + SearchHost 160，其下 6 个 WebView2 共 387 + ShellExperienceHost 105 + StartMenu 177）。但 SearchHost/StartMenu 父进程都是 1404，判断不了是谁拉起 ⇒ **公平对比必须无 explorer 跑一次**。
- **两个待拍板**：Fileman 要不要做 shellex 宿主；`explore` 用 IFEO 还是 shadow 兜。

### 下一步（用户原话"做1"已完成，等他选）
用户问"全覆盖做完没" → 答：**没做完，差在入口和长稳**。仍是并存模式（explorer 在跑，`Winlogon\Shell` 从没真切过，只验过 HKCU 分支并还原）。三阶段计划：①只读探针（本轮完成）②真切 shell + 用户按 20 项清单手测（Alt+Tab/托盘/右键/拖放/输入法/动画）+ 无 explorer 内存对比 ③长稳挂着（休眠唤醒、副屏、全屏游戏、WPE 重启）。**红线：禁止 SetCursorPos/SendInput，交互必须真人手测。**

---

## ⭐ 当前状态速览（2026-11-28 22:17，超级搜索调节组 + 深浅双向联动，**全部未提交**）

### 22:17 换号交接点（新账号第一件事读这里）

最新提交 **`ad08631`**（搜索面板固定高度）。工作区 **10 个文件未提交**，release 已构建、测试全绿、真机消息级探针已验证，**但没 commit、没跑本轮全量 clippy、没经用户视觉最终确认**。别擅自 commit，先问用户。

未提交清单（5 改 + 5 新增）：
- M `apps/dock/src/app.rs`(+114) `apps/dock/src/search_panel.rs`(+810) `crates/muelle-shell/src/{lib.rs,search.rs,system.rs}`
- ?? `crates/muelle-shell/src/{controls,darkmode,animation,transparency,mic}.rs`

**本轮做的**：用户拍板「超级搜索代替一大部分设置」，新增「调节」组排在结果最前，第一行就是行内控件（不是跳系统设置）。10 项：主音量、应用音量、静音、输出设备、亮度、深浅模式、系统动画效果、Winova 毛玻璃、Windows 透明效果、麦克风静音。**不做**：Wi-Fi/蓝牙（用户排除）、夜灯（无稳定 API）、文件内容搜索（早前实测否决）。

**深浅双向联动**（用户临时追加，已拍板）：系统→Winova 走 `ImmersiveColorSet` 广播 compare-first + 启动时对齐；Winova→系统走 `app::set_dark` 写 `AppsUseLightTheme`/`SystemUsesLightTheme` 两个 DWORD + 带超时的 `SendMessageTimeoutW(HWND_BROADCAST)`；settings 独立进程写盘入口经 `reload_config` 也已接上。统一门面 `crates/muelle-shell/src/controls.rs` 导出 `Slider/Toggle/Devices` + 18 个自由函数，值 0..=1，不可用一律置灰 + 中文 reason。深浅模式读 `AppsUseLightTheme`（**不是** `system::uses_light_theme()` 读的 `SystemUsesLightTheme`，自定义模式下两者可不同）。

**键位（用户拍板，别自造第二套）**：滑块 `←→ ±2%`、`Shift+←→ ±10%`、`Enter` 主音量切静音；开关 `Enter`/`←→` 都切换；滚轮**方案 A** —— 指针落在滑块矩形内就调值（上 +2% / 下 -2%）且列表不滚，指针在别处照旧滚列表；判定只看位置，不看选中。

**验证结果**：`cargo check -p winova` + `cargo build --release -p winova` 通过；单测 `muelle-shell` 100 passed、`winova` 118 passed；新增文件 clippy 全清零（存量 7 个 lint 没动）。真机截图在 `G:/Coding/tmp/{vol,dark,bright,devices,appvol,mic,glass,trans,anim,link-before,link-after-enter,link-after-broadcast}.png`，面板全程 980×513（打字闪烁那个 bug 没回来）。亮度这台不支持 → 置灰「此显示器不支持调节」；微信未在播放 → 置灰「该应用未在播放」；输出设备展开两行、当前默认打勾。
**双向联动可逆实测**：面板按 Enter → 系统 `AppsUseLightTheme` 1→0、面板亮度 245→91（变深）；写回 1 + 广播 → 面板亮度回 245。结束时系统主题已恢复 1/1。

**本轮修的 4 个真 bug，别回退**：
1. 搜「麦克风」会让进程**静默退出**：`mic.rs` 对 `PROPVARIANT.pwszVal` 手动 `CoTaskMemFree` 造成二次释放，release 是 `panic="abort"` 所以 stderr 连 panic 都没有。改成和 `audio_devices::friendly_name` 完全一致（**不手动释放 pwszVal**）。
2. 新 helper `toggle(state)` 与模块原有 `pub fn toggle()`（热键入口）撞名 → 已改名 `toggle_view`。
3. `save_settings` 用 `..disk` 只写 roster，`dark`/`glass_blur` 不落盘：系统被外部改过后 config.json 滞后，下次 settings 保存会把系统拽回。新增 `save_appearance`，在 `set_dark`/`set_glass_blur` 后写盘；启动时仅当磁盘 != 系统时对齐写一次（正常启动零写盘）。
4. 深浅开关换肤原本靠异步 `THEME_ASKS`，排队期间面板仍是旧色 → `activate()` 里对 DarkMode 同步 `apply_theme()`。

**已知边界 / 待办（如实交接）**：
- `set_master_volume` **不自动解除静音**（与 Windows 原生滑块不同）。用户没拍板要不要改。
- settings 窗口若早于主题切换就打开，前端持旧 Config 快照，之后保存任意项会把系统切回旧值。彻底修要改 Tauri 后端 `merged_with_disk` 或让前端重拉，本轮没动 `apps/settings/**`。
- **控制中心「整块底」没有回归**：像素差分只有 50.2% 像素变化，差异是互相分离的圆角卡片而非整块矩形，DWM 仍是 `DWMSBT_NONE(1)`。用户 20:48 那张附件实际是**搜索面板**。真看到整块底要抓一张控制中心原图再定位，别盲改材质。
- `is_dark()` 最终源码为 `.is_none_or(|v| v == 0)`：读到 `0` 为深色、读到 `1` 为浅色、**读不到按深色兜底**（与 `Config::default().dark = true` 一致）。此前在 a/b 方案（启动对齐写盘 / 缺失兜底值）间反复横跳的旧措辞**全部作废，以源码为准**。「启动对齐写盘」仍保留；兜底方向是深色不是浅色，**不要再改**。
- 探针脚本都在 `G:/Coding/tmp/`（**不在仓库**）：`search-shot.py`（PostMessage 开关 + WM_CHAR 打字 + 截图）、`theme-link-probe.py`（可逆深浅联动）、`cc-diff.py`（控制中心像素差分）、`winova-start.py`（带 stderr 重定向启动）、`cc-shot.py`。换机器要复制。
- 用户明确要求**团队方式**调用子 agent（具名成员，他要看进度）；不要用他看不见的后台 Agent。
- 红线不变：禁止 `SetCursorPos`/`SendInput` 模拟输入，交互必须真人手测；视觉改动每步给图；用户拍板的数值是常量，别顺手优化；只改点名的东西。

**下一步**：先问用户再 commit；真人手测滑块/滚轮/点击/连按深浅/麦克风与输出设备实际切换；由用户决定是否修「调音量自动解除静音」与「settings 陈旧快照」。

## ⭐ 当前状态速览（2026-11-28 20:20，索引线通了）

### 20:20 真机全量通过（提交 `97da6c5`）

`--scan --save` 一次跑通四个卷：C 5.62s / D 2.11s / G 3.21s / E 走遍历 0.11s，合计 **2,786,059 条**，快照 176.3 MB，写 1077 ms。**G 盘零停滞**（防卡死那套没被触发）。载入热 12 ms、冷 41–59 ms；管道端到端查询 12–25 ms。

排名修了一处实测发现的缺陷：名字完全相等时 `.md` 会比 `.exe` 短，于是搜 `wechat` 首条是 `wechat.md`。现在 `.exe/.lnk/.msi/.bat/.cmd/.url/.appref-ms` 在同层同分时优先。`crates/muelle-index/examples/hits.rs` 可直读快照核对排名，不需要装服务。

**服务里跑的还是改排名之前的 exe**，要生效需 `--uninstall; cargo build; --install`（不必重扫，格式没变）。

**已知缺口**：E: 没有 USN 日志（journal_id 0），它的变化只能靠下次全量扫描；`Skip::max_entries` 仍是 500 万，这次 279 万没撞上，撞上会报 `Event::Capped`；查询再快需格式升 v2（每条存 4 字节折叠前缀，+11 MB），暂不做。

## ⭐ 当前状态速览（2026-11-28 19:20，索引快照 + 增量已提交，**待提权装服务实测**）

### 20:05 MFT 解析偏移修正（提交 `8bb09b1`）——给下一个接手的人

手写 `FSCTL_ENUM_USN_DATA` 解析时我用了 **USN_RECORD_V1** 的偏移，V2 里对不上：名字长度读到 `SecurityId`（本机恒 0）→ 每条记录都被当「无名」静默跳过 → 四个卷全部「枚举成功、0 条」，零错误。
正确偏移：**V2 属性 52 / 名字长度 56 / 名字偏移 58 / 名字 60**；**V3 属性 68 / 长度 72 / 偏移 74 / 名字 76**（128 位 ID 把后面推了 16）。核对来源：`usn-journal-rs` 的 `buffer[offset+56..58]` 写的就是 FileNameOffset=60。
合成测试记录原本也照错偏移写，所以测试全绿照样错——现在合成记录的 `SecurityId` 固定 256，偏移一错必红。
另外：`name_at` 小于记录头或 `name_len` 为奇数 → 记 Malformed（不再静默）；撞 `Skip::max_entries`（500 万）上报 `Event::Capped`；快照少于 1000 条拒绝覆盖已有快照（这次 209 条把完整快照盖掉了）。

**未验证**：真实盘 `--scan --save`（需提权）。C 盘只剩 4.0 GB。

### 19:20 快照落盘 + USN 增量（A1+B1，已提交 4 笔）

用户点名的两件未完成事项：**索引不知道文件变化**、**每次启动重扫**。它们是同一个问题的两面——快照必须记住「读到哪条日志」才有意义，而只有快照存在才谈得上续读。

**代码**（`eee52a7` `0b0381d` `907ddef` `582bd3c`）：
- `crates/muelle-index/src/store.rs` 新格式 v1：`header 64B │ entries 16B/条 │ names │ 键表 8B/条 │ 索引 4B/条 │ 卷表 32B/卷`，落 `%ProgramData%\Winova\index-v1.bin`。临时名 + `MoveFileExW(REPLACE_EXISTING)` + `sync_all`；校验 magic/版本/header FNV/长度互校/键表有序/索引不越界，任一不过就重扫。
- 键 = `(卷号 << 48) | 记录号`。**记录号只在一个卷内唯一**，不带卷号三块盘会互相冒充。
- catalogue 拆成「映射的基底 + 可增长增量」：映射不能追加，变化写在旁边；删除只在位图里打标，不移动任何索引；`seal` 才丢死条目 + 重编号 + 重建键表（47 ms / 140 万条）。
- `journal.rs`：`FSCTL_READ_USN_JOURNAL` 只保留 `FILE_CREATE`/`FILE_DELETE`/`RENAME_NEW_NAME`；**位置每条记录都推进**（包括被忽略的），否则下一轮重读整段。`journal_id` 变或 wrap 过就按卷重扫，其余卷不动。
- 写快照时机：构建完一次；之后日志涨过半个容量再写。平时变化只在内存里，重启靠日志重放补回。

**实测**（140 万条合成树，`cargo run --release --example snapshot -p muelle-index`）：seal 47 ms、快照 59.5 MB（44.6 B/条）、写出 152 ms、**映射载入 7.3 ms**、载入后私有分配 **0**（页面属文件缓存）、查询结果与扫描版逐条一致、查询 7.2 ms。对比重扫 6.0 s / 私有 93.4 MB。

**没做的**：非 NTFS 卷（`walk` 回退）没有 FRN，`journal_id` 留 0，`load` 会拒绝整份快照改重扫——这台机器三盘都是 NTFS，先把简单路径做对。

**待用户提权执行**（exe 被 SYSTEM 服务占用，当前 `target/release/winova-index.exe` 仍是旧版）：

```powershell
cd G:\CodeProject\AdvancedUI
$exe = "target\release\winova-index.exe"
& $exe --uninstall
cargo build --release -p winova-index
& $exe --scan --save
& $exe --load --bench "config,zzqqxx"
& $exe --install
```

`--scan` 默认**不**落盘（它通常只点名一两个卷，写下去会把完整快照换成半份），`--save` 才写。`--load` 不需要提权。

### 17:25 内存复核：真实 41 字节/条，扩容空位已清零

用户要求「内存必须比 Windows 低、跟开源优先项目持平」。核实下来原报告的 118 字节/条是**容量口径**，含 `Vec` 翻倍留下的空位：

| 口径 | G 盘 681,792 条 |
|---|---|
| 修复前 | 48.0 MB（73.8 B/条），条目槽位 1,048,576 / 实际 681,792，名字池 32.0 / 16.3 MB，**浪费 21.3 MB = 44%** |
| 修复后 | **26.7 MB（41.0 B/条），浪费 0** |

- `Catalog::shrink()`：构建结束后 `shrink_to_fit` 两个 `Vec`。只在**全部卷扫完**调用一次；卷间调用等于每次重建整个目录。
- 逐卷发布时**跳过最后一个卷的克隆**：原来最后一份克隆几毫秒后就被最终发布替换，纯粹把峰值翻倍。
- 扫描期私有内存峰值 **37.1 MB**（终值 1.4 倍）。旧服务（210 万条、未修复的构建）私有 **315.3 MB**，换成新构建后应降到 ~90 MB。
- 查询判定顺序改掉：原来每个名字都要先逆向扫一遍找 `.`（`stem`），再比相等，最后才查包含。改成先 `memchr` 查首字节（`memchr` 2.8 **本来就在依赖树里**，新增直接依赖不增加任何代码），命中才做后续判断。681.8k 条实测：零命中 7.5 ms、`config` 13.0 ms，约 **9.8 ns/条**。
- 新参数 `--bench "a,b"`（配合 `--scan`），一次跑多个查询，可同时看到零命中成本与全命中成本。

**横向**：41 B/条 vs Everything 官方 75 MB/100 万文件 → 我们省约 45%，磁盘 0 vs 45 MB。延迟 10 ns/条，276 万条约 25–35 ms，Everything 在 10 ms 以内，**这一项没有持平**，已知差距。

**待用户提权复测**（一条命令，含停服务、测 C 盘 MFT、重新装服务）：

```
& "G:\CodeProject\AdvancedUI\target\release\winova-index.exe" --uninstall; & "G:\CodeProject\AdvancedUI\target\release\winova-index.exe" --scan C --bench "config,zzqqxx"; & "G:\CodeProject\AdvancedUI\target\release\winova-index.exe" --install
```

### 17:30 C 盘实测 + 一个真 bug

用户已跑：C 盘 MFT **1,417,515 条 / 93.4 MB / 69.1 字节/条**，扫描 6.08 s，`config` 37.7 ms、零命中 14.1 ms。名字池 71.8 MB、**平均 53.1 字节**（G 盘只有 25.0）——C 盘 `System32` 抽样平均 34 字符，`WindowsApps`/`Package Cache` 的 GUID 名把均值拉上去，不是 bug。名字占总内存 77%。

- **有界堆方向反了，已修**：`BinaryHeap` 是最大堆，代码按最小堆语义淘汰，结果**把当前最优的那条弹出去、留在堆里的是先扫到的弱结果**。只在匹配数 > `limit` 时暴露，小样本测试全绿。修法：`BinaryHeap<Reverse<Ranked>>`，`peek` 指向最差。新增两个测试（末尾精确命中 / 三前缀一精确争两个名额）。
- 中文查询 67 ms（276 万条旧实现）→ **6.4 ms**（68 万条），靠 `memchr` 的 SIMD 首字节扫描。
- 试过把排序压成一次 `u64` 比较，实测零收益（6.3/15.6/22.8 ms 对 7.5/13.0/18.8，全是误差），**已回退**。
- **结论：不做内存索引**。三元组倒排要 290 MB（7240 万投递 × 4 B），首字节分桶 5.7 MB 但只能剪枝前缀、解决不了子串，落盘版 60–90 MB + 页缓存才是唯一划算的路。数字写进 `docs/index-baseline.md`。

**服务要重启一次才吃到堆修复**（现在跑的是 17:24 的 exe）：

```
& "G:\CodeProject\AdvancedUI\target\release\winova-index.exe" --uninstall; & "G:\CodeProject\AdvancedUI\target\release\winova-index.exe" --install
```



### 16:40 索引：服务端、客户端、面板接入全部完成

三块新代码，全流程已在真机跑通：

| 位置 | 内容 |
|---|---|
| `crates/muelle-index/src/mft.rs` | MFT 读取。`usn-journal-rs` 的 `FSCTL_ENUM_USN_DATA` 是顺序 IO，一次元数据扫描代替逐文件遍历。**该 API 不返回文件大小**，这条路径下 `size` 恒为 0，UI 必须读成"未知"。记录无序，所以先收集、按 parent 排序、再从记录 5（根目录）广度优先，路径才正确、孤儿自然脱落。4 MiB 读取缓冲（库默认 64 KiB）。 |
| `apps/index` → `winova-index.exe` | 服务本体。子命令 `--serve` / `--install` / `--uninstall` / `--status` / `--scan [盘符]`。**拿不到 MFT 就自动降级到目录遍历**，所以不提权也能跑，只是慢。 |
| `crates/muelle-shell/src/index_client.rs` | 管道客户端，面板用。服务没起时返回空、不报错。 |
| `apps/dock/src/search_panel.rs` | 「文件」组接进 `Win+S` 面板。 |

**实测（未提权，全量三卷，目录遍历降级路径）**：

- 2,759,926 条（2,304,019 文件 / 455,903 目录），耗时约 9 分钟
- 进程内存 **233.4 MB 私有 / 153.7 MB 工作集**，84.6 字节/条
- 查询 0.09–7 ms（英文），中文 `报告` 67 ms —— 瓶颈是每个名字一次 `iter().position()` 调用，已记为待优化项（首字节分桶或整池 memmem + 二分定位）

**协议**：`\\.\pipe\winova-index`，纯文本行，一行一个请求。
`PING` → `PONG`；`STATUS` → `<ready|scanning> <entries> <files> <dirs>`；`SEARCH <limit> <query>` → 首行条数，随后每行 `<D|F>\t<完整路径>`。

**计划任务**：走 `schtasks /Create /XML`（命令行参数表达不了 `ExecutionTimeLimit`）。定义里必须 `<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>`，否则默认 72 小时被掐；`<UserId>S-1-5-18</UserId>`（SYSTEM）+ `RunLevel HighestAvailable`；`MultipleInstancesPolicy IgnoreNew`；失速重启 3 次。**XML 用 UTF-16LE 带 BOM 写**，Task Scheduler 就是这么导出的。

**本轮四个坑，都有代价**：

1. **客户端 `BufReader` 不能每次读一行就新建**。第一次 `read_line` 会把后续几行一起读进缓冲区，`BufReader` 一 drop 缓冲区就没了，表现为"永远只读到第一行"。必须持有同一个 reader。
2. **面板 `WS_EX_TOPMOST` 是创建时的那一次，不等于现在仍在最前**。WorkBuddy 这类同样置顶的应用会在之后再置顶一次，把面板压在下面；此时 `IsWindowVisible` 仍返回 1、`GetWindowRect` 也正常，只有 `WindowFromPoint` 能看出来。修法：`show()` 里每次 `SetWindowPos(HWND_TOPMOST)`。**这是原有缺陷，不是本轮引入的。**
3. **全扫完才发布 = 用户白等**。改成分卷发布：每扫完一个卷就把 catalog `clone()` 进 `Arc` 发布一次（两个 Vec 的平拷贝，几十毫秒）。C 盘扫完即可搜，D 盘机械盘在后台继续。
4. **`files_ready` 缓存会锁死**。面板在索引就绪前打开时会一直认为"没索引"，之后再也不会查。修法：`request_files` 里未就绪时重新问一次 `STATUS`。

### 待用户执行（我这边没有管理员权限）

```
（右键开始菜单 → 终端(管理员)）
C:\<repo>\target\release\winova-index.exe --install
```

装上之后服务以 SYSTEM 身份开机自启、走 MFT，首次扫描从 9 分钟降到接近磁盘顺序读的速度。`--uninstall` 撤销，`--status` 查看。

### 16:25 索引：核心 crate 已落地，落盘改回 C 盘

**`crates/muelle-index` 已经存在并通过 26 项测试、clippy 零告警。** 这是文件名层的全部逻辑，零外部依赖。

| 文件 | 内容 |
|---|---|
| `catalog.rs` | `#[repr(C)] Entry` **16 字节**（`parent u32` / `name_off u32` / `name_len u16` / `flags u16` / `size u32`）；所有名字塞进一个 `Vec<u8>` arena；**不存完整路径**，靠 parent 链重建。常量 `NO_PARENT` / `DIR` / `HIDDEN` / `SYSTEM` / `SYNTHETIC` / `SIZE_LARGE`。 |
| `query.rs` | **两遍扫描**：第一遍只收 exact(100)/prefix(80)，第二遍才收 substring(50)，否则长尾会把完美匹配挤出 limit。排序 score desc → 名字短优先 → index。`contains_fold` 用 `iter().position()` 走 memchr。 |
| `scan.rs` | 无权限降级扫描（`read_dir` 递归 + 显式栈）。`Skip` 默认跳 23 个重目录（node_modules/.git/target/AppData/WinSxS/$Recycle.Bin…），**精确名匹配 + 大小写不敏感**，不用子串规则（会误杀 bin/build）。junction/symlink 一律跳，防环。 |
| `examples/measure.rs` | 实测入口，见下。 |

**实测**（`cargo run --release --example measure -p muelle-index -- "C:\Windows\System32" "C:\Program Files"`）：

- 69,020 条（62,367 文件 / 6,651 目录）→ **4.1 MB / 62.7 B 每条**
- 构建 **0.80 s**（纯目录遍历，无提权）
- 查询 **0.1–0.3 ms**
- 外推：300 万条 ≈ 188 MB、扫描 ≈ 9 ms

对照 Windows 的 136.3 MB 私有内存：300 万条时我们略高，**但那 136 MB 是在一个条目都没有的空库上占的**。这还没做名字池去重（同名 `index.js` / `README.md` / `package.json` 在真实磁盘上占比很高），去重后预计再降三成。

**落盘位置改回 C 盘，撤回 15:15 节「放 D 盘」的建议。** 依据是实测介质：C = KINGSTON SA400S37240G **SATA SSD**，D = WDC WD10EZEX-08WN4A0 **机械盘 7200 rpm**，G = Colorful CN600 PRO **NVMe**。上一版只按「剩余空间」排序选了 D，没看介质；索引是随机读密集，机械盘上慢一个数量级。**默认 C，不提供改盘选项。**

空间核算（实测文档区：桌面/文档/下载/图片/视频/音乐）：36,651 文件 / 6.3 GB，其中可解析正文仅 **1,380 文件 / 100 MB** → 倒排 15–30%，即 **15–30 MB**。文件名层不落盘。**C 盘 1.68 GB 够用，不需要清 C 盘，也不需要删 edb。**

**edb 查证：文件不存在。** 管理员身份执行 `Get-Item` 报 `ItemNotFoundException`「路径不存在」。权限因素已排除：`Data` 目录存在但普通用户连枚举都被拒，管理员过了这一层仍报 NotFound。注册表 `SetupCompletedSuccessfully=1` / `IntegrityCheckCompleted=1` / `IndexerCatalogVersion` 齐全 → **注册完整、库缺失、索引器空转**，这就是 CPU 恒 0 的原因。基线表磁盘栏已改记「0 / 不存在」；**不要再拿本机当「Windows 索引占 5–10 GB」的证据**，那条只能引用外部量级口径。

详细数据与复测方法见 `docs/index-baseline.md`（新增「edb 查证结果」「Winova 索引：已实现的测量」「落盘位置：C 盘」「系统索引能否改盘」四节）。

**下一步（用户指定顺序，不要跳去做组件面板）**：① MFT 读取（`usn-journal-rs` 0.5.0）+ 计划任务 + 命名管道；② 接进搜索面板；③ 全文层。**组件面板用户明确说「记住就行」，现在不要动。**

### 15:55 桌面组件（时钟/占用/日历/音乐/天气）点不动的两个叠加原因

两个都修了，`widgets/mod.rs`：

1. **`WS_EX_LAYERED`**：`widget_window()` 建窗时带着这个位。挂了 DComp 合成表面的 layered 窗口在 USER32 眼里**没有任何像素**，`WindowFromPoint` 直接跳过整个卡片 —— 按钮和拖动从来没收到过消息。DComp 不需要这个位，删掉。全文件没有 `SetLayeredWindowAttributes` / `UpdateLayeredWindow` 调用，删它零副作用。
2. **Z 序**：`WinovaDesktopHit` 是全屏点击捕获层，z 序在 285 附近；`restack_below_desktop()` 把卡片沉到 `WinovaDesktop`（285）之下 → 卡片实际落在 286-290，**比捕获层低 4 个槽**，所有点击归捕获层。改法：锚点从 `WinovaDesktop` 改成 `GetWindow(FindWindowW("WinovaDesktopHit"), GW_HWNDPREV)` —— 卡片插在捕获层正上方、用户窗口下方。

验证：`G:/Coding/tmp/widget-hit3.py` 枚举 `WinovaWidget` 并在窗口中心问 `WindowFromPoint`，修复前全部落到 `WinovaDesktopHit` / 别的窗口，修复后返回 `SELF`。左列两张卡被 Chrome 窗口真实遮挡（那是正常遮挡，不是 bug），音乐卡在**左中**（`music [0,1]`），要手测得先把 Chrome 挪开。

按钮命中逻辑在 `music.rs::click()`：`y = side*0.845`，容差 `side*0.10`；上一首 `x = side*0.30`，播放 `side*0.50`，下一首 `side*0.70`。逻辑没动过，之前只是窗口收不到消息。

### 索引：选型与基线
- 引擎 `usn-journal-rs` 0.5.0（MIT，`windows` 0.62 与 lock 一致）。它只做 IO 层，不建索引。三处可调点见 15:15 节。
- **不做 IFilter**（用户拷问后撤回）：Vista 时代设计、进程内 COM 无沙箱、一个第三方 IFilter 崩溃拖死调用方、覆盖取决于用户装了什么。改走 Rust 原生解析（`docx-rs` / `calamine` / `pdfium-render` / `encoding_rs`）。
- 架构：`winova-index.exe` + 计划任务（`PT0S` 无限时限）+ 命名管道，三卷全索引，可逐卷取消。`WSearch` 默认不动，设置里给开关，记录原值、关闭写回原值。
- 两个正交旋钮：**覆盖范围**（全盘/白名单）与**索引深度**（0 文件名 / 1 + 文档正文 / 2 + 冷门格式）。用户选**深度 1**。
- **基线数据落在 `docs/index-baseline.md`**：Win11 build 26300.9711（26H2）；`SearchIndexer` 63.5MB/39.5MB 私有、CPU 0s；`SearchHost` 158.6MB/96.8MB；合计 222.1MB WS / 136.3MB 私有。**实测内容搜索完全不可用**——桌面放 `.txt`/`.md`/`.py` 三个同内容文件（关键字 ZULFIQAR-4729），开始菜单全部搜不到，连唯一有 IFilter 的 `.txt` 也没命中；建文件后 12 秒采样 CPU 恒 0。edb 大小读不到（`Data` 及以下 ACL 锁 SYSTEM），待管理员补。

---

## ⭐ 当前状态速览（2026-11-28 14:45，Launchpad 右键隐藏 / 双色光环 / 垃圾过滤 —— 已跑通，**未提交**）

### 现场
- 最新提交仍是 `f45dc81`。**工作区 6 个文件未提交**：`apps/dock/src/launchpad.rs`、`crates/muelle-shell/src/apps.rs`、`apps/dock/src/app.rs`、`apps/dock/src/search_panel.rs`、`apps/dock/src/strings.rs`、`HANDOFF.md`。
- `cargo build --release -p winova` **EXIT=0 且 launchpad.rs 零告警**；`cargo test --release -p winova` **115 passed**；`-p muelle-shell` 全绿。clippy 剩下的告警都在别人的文件里（boot_guard / file_actions / file_assoc / notifications / radios / desktop_icons），本轮没新增。
- `target/release/winova.exe` 已用最终源码重建并**正常参数重启**（当前运行中，pid 19324 左右）。

### ⚠️ 本轮最大的坑：`WM_RBUTTONDOWN` 没 import
`match msg.message { ... WM_RBUTTONDOWN if msg.lParam.0 == 0 => ..., WM_RBUTTONDOWN => ... }` —— 常量没在 `windows::Win32::UI::WindowsAndMessaging` 的 use 列表里，于是这两条**不是常量模式而是绑定模式**，等价于 `_ if lParam==0` 和 `_`：整棵 match 被污染，任何消息（含 `WM_LBUTTONUP`/`WM_MOUSEWHEEL`）都掉进菜单分支，后续手臂全成 unreachable。表现为「右键菜单一直不出来 / 打印 39 万次 rbutton 0,0 / 菜单刚出现就被关掉」。**编译器只给 `unused variable: WM_RBUTTONDOWN` 一行警告，不报错**——以后 match 常量前先确认那行没有 unused 警告。

### 本轮做完（都已实测）
1. **悬停光环 B 方案**（用户只说「先看看 B，但要能回退」）：`selection` 白 30 填充 + 白 216/1.5px 描边，外面再叠一圈**不填充**的 `selection_edge`（黑 72、1.5px）补对比度。`rounded_stroked()` 新函数带 `thickness` 参数（`rounded`/`rounded_in` 保留）。**回退开关 `WINOVA_PAD_HALO=a`（或 `soft`）回到旧单白环**，`halo_style()` 读环境变量。AB 图 `G:/Coding/tmp/halo-ab.png`。**还留着两条 probe**：`[pad] halo` / `[pad] move`（`WINOVA_PAD_PROBE` 下才打印）。
2. **垃圾条目过滤**（`apps.rs::is_junk`，348 → 314，丢 34 条）：三条腿 = `junk_name`（CJK「卸载/修复/安装程序/更新程序」包含即弃 + 17 个英文 token + 「… Reference」三词以上尾缀）、`installer_target`（EXE 名以 setup/installer/updater 结尾，或 setup|install|update|repair 后跟数字/_/-/空格）、`orphan_plugin`（目标是卸载器且名字含 " for "，如 "Neat Video for Premiere"）。另外加了**名称去重**：注册表条目只是给 Start Menu 条目补版本号且指向卸载器时丢弃（Afterburner 4.6.5 / RTSS 7.3.4）。逐条核过 MacType / iLok / SoundID Reference / PACE / ShaperBox / Valhalla / Unity Web Player / HuyaClient / 超凡双生 / 恢复驱动器，**无误杀**。
3. **手动隐藏**（用户接受「结构规则 + 手动隐藏」两条腿）：右键 tile → 菜单「从 Launchpad 隐藏」→ 写 `%LOCALAPPDATA%\Winova\hidden-apps.json`（`[{id,name}]`，按 id 比对）→ 重建网格 → 右下角出现「已隐藏：N」小字，点它 `restore_hidden_apps()` 全部还原。API 在 `apps.rs`：`hidden_apps()` / `set_app_hidden()` / `restore_hidden_apps()`，`installed_apps()` 内部走私有 `visible()`。
4. **顺手修的两个真 bug**（都是这次才暴露的）：
   - **按下被菜单/chip 吃掉后，抬起会穿透成「点空白」把 Launchpad 关掉**。加 `press_spent: bool`：菜单分支和 chip 分支按下时置位，`WM_LBUTTONUP` 开头 `mem::take` 到就直接 return。`close()` 里清零。
   - **重建网格后所有图标停在灰色占位方块**。`rebuild_apps()` 现在结尾调 `prime_icons()` + `pump()`；`pump()` 的提前返回从「`collect()` 为空」改成「`collect()` 为空 **且** 每个 tile 都已有 brush」——因为重建时位图还全在缓存里，缓存命中不发 `ICONS_READY`，原来那条捷径会让填充逻辑永远不跑。
5. 删掉本轮产生的两条死代码 `launchpad::window()` / `is_open()`（Dock 改浮在上面之后没人调了）。

### 验证方式（PostMessage 探针，没动真实鼠标）
`G:/Coding/tmp/pad-right.py`：打开 pad → 在 tile0 中心 Post `WM_RBUTTONDOWN`（lParam 带坐标）→ 截图 `menu-r.png` → 点菜单行 → `menu-hidden.png` → 点 chip(1420,896) → `menu-restored.png`。链路真跑通：`3D 查看器` 消失 → 网格重排、图标仍是彩色 →「已隐藏：1」出现在页点行右端 → 点 chip 后还原成 `3D 查看器` 在首位，`hidden-apps.json` 变 `[]`。AB 拼图 `G:/Coding/tmp/hide-restore-ab.png`。

### 未完成 / 下一步
1. **用户还没看过这一轮的视觉**（右键菜单、双色光环、隐藏 chip）。给他看 `hide-restore-ab.png` + `halo-final-crop.png` 再往下走。
2. **图标清晰度按用户要求冻结**：他「自己再考虑要不要用生图模型重绘，先别动」。测量结果在 `G:/Coding/tmp/app-icons.csv` + `apps-audit.md`（脚本 `app-icons.py`）：348 条 → 可测量 168 条，**≥128px 154 条 / 70–127px 0 条 / <70px 14 条 / 打包应用 134 条**。结论：用户圈的那批（Afterburner / Afterburner 4.6.5 / HuyaClient / 超凡双生 / 恢复驱动器）**源文件本身只有 32/48px**（`MSIAfterburner.exe` `[16,24,32,48]`、虎牙 `unins.exe` `[32,48,64,96,128]`、Steam 缓存 `.ico` 只有 `[32]`），塞进 70 逻辑像素的槽无解；虎牙是唯一 128→70 的 DWM 双线性重采样。
3. 真机手测：右键菜单在深/浅壁纸上的可读性、隐藏后**重启 winova 仍记得**、多次隐藏/还原后 `hidden-apps.json` 不重复、右键点在文件夹/搜索框上不应弹菜单（目前只在 `open_folder.is_none() && rename.is_none()` 时才弹）。
4. **未经用户确认不要 commit**。

---

## ⭐ 当前状态速览（2026-11-28 13:05，换号 —— Launchpad 改造进行中，**用户叫停、未提交**）

### 现场（新号先读这一节）
- 最新提交 `f45dc81`。**工作区 4 个文件未提交**：`apps/dock/src/launchpad.rs`（+734 行）、`crates/muelle-shell/src/apps.rs`（+168 行）、`apps/dock/src/app.rs`、`apps/dock/src/search_panel.rs`。13:0x 重跑 `cargo build --release -p winova` **EXIT=0**（只有原有 15 个 unused 常量告警），产物 `target/release/winova.exe` 已更新到最新源码。
- 为解除 exe 锁，我 kill 掉了当时运行的 winova（pid 2128），**没有重启**。手测前先按正常参数启动 `target/release/winova.exe`。
- 本轮改动**没有跑过 test/clippy，也没给用户看过最终视觉**。用户 13:02 原话「先别做了，先更新一下 handoff 跟 memory，我准备换号了」。接手先问用户是否继续、从哪继续，**别擅自 commit，也别自作主张往下改**。

### 13:20 用户报的两个问题（已修、已编译、已在跑）
1. **Launchpad 悬停指示框消失**（用户 13:10 报）：`selection`（图标 halo）为了让分页滑动和文件夹缩放跟着走，已从 root 挪进 `grid` 当子视觉；但 `rebuild_apps()` 开头 `self.grid.Children()?.RemoveAll()?` 把它一起清掉了，而且**只重建 tile、不会把 halo 放回去** → 启动时 `prepare()` 那次重建之后就再也没有指示框。修法：`RemoveAll` 之后立刻 `grid.Children()?.InsertAtBottom(&self.selection)`（halo 在下、tile 在上）。实测：同一会话里悬停 tile0 / tile25，各自区域的亮度分别 +3.6 / +2.9 → halo 跟着指针走。**halo 是白色 20 填充 + 90 描边，浅色壁纸上很淡，肉眼容易以为还在丢失，别急着再改颜色。**
2. **Dock 改成浮在 Launchpad 上面**（用户 13:15 改主意，苹果就是这么做的）：`app.rs::place()` 原来在 `launchpad::is_open()` 时把 Dock 插到 launcher 之下，现在恒为 `HWND_TOPMOST`；`restack_shell()` 的 `place_windows()` 在 launcher 之后跑，所以 Dock 落在 launcher 之上、菜单栏仍在最前。截图 `G:/Coding/tmp/pad-hover5.png` 可见 Dock 浮在 Launchpad 上。
3. 顺带：`launchpad::window()` / `is_open()` 现在没有调用者（两条 dead_code 告警，保留，别删）。新版已 kill 旧的、重新启动（正常参数），改动仍未提交。

### 本轮目标与已完成（用户三条要求）
1. 「修复 launchpad 点开缓慢」；2. 「文件夹点开动画 + 文件夹改名，剩下的你自己想」；3. 「macOS 是左右切屏，改成左右切屏」→ 后又追加「改成通过鼠标滚动来切页」「下面显示几个点作为指示器」「搜索应用这个框往下调一些」。

**慢启动：三条根因都实测过（探针 `WINOVA_PAD_PROBE`）**
- 冷启动应用扫描 ~970 ms，其中 `shell:AppsFolder` 打包应用 921 ms（菜单 20 ms / 注册表 21 ms）。`crates/muelle-shell/src/apps.rs` 加内存缓存 `CACHE` + 磁盘缓存 `%LOCALAPPDATA%\Winova\apps.json` + `SCAN` 锁，导出 `warm_installed_apps()` / `forget_installed_apps()`；`search_panel.rs` 删掉自己的私有 `APPS`，改吃同一份缓存（启动预热逻辑也改成调 `warm_installed_apps()`）。**注意磁盘缓存不会自动发现新装/卸载的应用**，有 `forget_installed_apps()` 可清。
- `app.rs` 启动时调 `crate::launchpad::prepare(&app.gfx, main_window())`，一次性建窗 + 350 个 tile；`prime_icons()` 从 `rebuild_apps` 挪到真正打开时 `open()` 才跑。
- 首次 `ShowWindow` 一个全屏 DirectComposition 窗口，DWM 要 ~300 ms 才出像素；改为窗口只建一次，关时 `SetWindowPos` 到 `PARKED = -32000` 而不是 `SW_HIDE`，开时再摆回原位（仍 `SW_SHOWNOACTIVATE`）。模态循环原来一次排空 366 条消息耗时 384 ms，挡住首帧；现在 `PeekMessageW` 只看自己的 `hwnd`，每帧最多 `MESSAGES_PER_FRAME = 48`，非动画分支也调 `apply()`。探针测打开从 ~500 ms 降到 ~0–100 ms（**非真人数字**）。

**左右切屏 + 滚轮**
- 所有页按 `x0 + page * w` 平铺，`slide: Spring`（`SLIDE_OMEGA = 34`）只推一层 offset；`grid_shift() = -(slide.value * w)`，`item_at` / `outside_grid` 命中前把 x 减掉该偏移，`visible_page()` 供 hit test 用。`step_page(forward)` 只改 `page` 和 `slide.target`，不做即时重排。
- `WM_MOUSEWHEEL` → `wheel_by(-delta)`，`WM_MOUSEHWHEEL` → `wheel_by(+delta)`；按 `WHEEL_DELTA = 120` 累计一格翻一页，`WHEEL_MEMORY = 400ms` 超时清零。方向曾写反，已改成 `forward = self.wheel > 0.0`。
- 底部指示器 `dots_y()` = 末行下方 `px(22)`；active 10 / 其它 7、gap 19，带暗色描边圈，`dot_at()` 可点击跳页。**坑：`rounded_in` 建 geometry 时必须传最终尺寸，事后只 `SetSize` 圆点是 1 px 麻点。**

**文件夹动画 + 改名**
- `zoom: Spring`（`SLIDE_OMEGA = 34`、`ZOOM_FROM = 0.86`）；点文件夹从该图标 `folder_center(index)` 由 0 放大，关闭从屏幕中心由 0.35 收回；`apply()` 同时给 `grid` 和 `folder_layer` 设 offset / center point / scale / opacity，选中光环挪进 `grid` 层跟着动。
- 文件夹标题行：左侧返回 chip（`'\u{E72B}'`）+ 居中标题，点标题或按 F2 进入内联改名；Enter 提交、Esc 取消、Backspace 删字、`WM_CHAR` 打字、IME 组字走 `read_composition`，`NAME_LIMIT = 40`。提交走 `save_folders()` 写 `%LOCALAPPDATA%\Winova\launchpad.json`。
- 搜索框位置：`SEARCH_TOP` 52 → **72**，`GRID_TOP` 148 → **156**。用户要求「往下调一些」，已改但**尚未经用户目测确认**。

### 未完成 / 下一步（按优先级）
1. **文件夹点击打不开**：PostMessage 在屏幕 (1098,277) 点「文件夹」tile 没进文件夹。已加临时探针：`WM_LBUTTONDOWN` 里打印 `item_at / page / slide / shift / open_folder`，`activate()` 的 `Folder` 分支打印 `activate folder {index}`。上一轮编译因 `GridItem` 缺 `Debug` 失败，**已补 `#[derive(Debug)]` 并重新编译通过**，下一步带 `WINOVA_PAD_PROBE=1` 跑 `G:/Coding/tmp/pad-shot.py` 看是坐标换算还是 hit test 问题。
2. **清理诊断代码**：删掉 `[pad] dots:` / `[pad] down` / `[pad] activate folder` 三处 probe，以及实验开关 `WINOVA_PAD_NOBLUR`、`WINOVA_PAD_NOFG`、`WINOVA_PAD_NORESTACK`；**保留** `WINOVA_PAD_PROBE` 下的计时打印。
3. 跑 `cargo test --release -p winova` / `-p muelle-shell` 和 clippy（可补滚轮累计 / 分页数学的单测），再由用户确认后 commit。
4. 真人手测：Win 键打开速度、真实滚轮/触摸板翻页、点指示器跳页、文件夹动画、改名（键盘 + 输入法 + 重启后持久化）、搜索框新位置。红线照旧：**禁止 `SetCursorPos` / `SendInput` 模拟真实鼠标键盘**，探针只 PostMessage。

### 探针与构建坑
- `G:/Coding/tmp/pad-shot.py`（`open` / `right` / `left` / `wheel` / `click:x:y` / `type:…` / `key:N`，最后截 PNG）、`pad-probe.py`（轮询 `IsWindowVisible` 测打开延迟）。透明 Launchpad 全屏窗口截图里白底不代表打开，要采样深色壁纸点 (60,300) 或直接查窗口可见性。
- `cargo build ... | tail` 的退出码是 `tail` 的；exe 被运行中的 winova 锁住会链接报 `os error 5` 且不更新产物 —— 先 taskkill 再 build，再启动。

---

## ⭐ 当前状态速览（2026-11-28 11:55，搜索面板第二轮：真图标 / 最近使用 / 点桌面可关）

### 这一轮改了什么（`search_panel.rs` 为主）
- **行内真图标**：`icons::load_icon(path, side)`（`IShellItemImageFactory`，会裁透明边、预乘 alpha）→ `Gfx::icon_brush`（自带 22.5% 圆角遮罩）→ `CompositionSurfaceBrush`。应用取 `AppEntry.id`（启动菜单 `.lnk` / `appref-ms` / `shell:AppsFolder\…` 都能直接喂 shell），窗口取 `OpenWindow.exe`（**新增字段**，`search.rs` 里 `process_name` 改成 `process_path`，全路径，`process` 仍存文件名给右栏显示）。行内 25 逻辑 px、右栏预览 60 px，缓存键 `"{side}:{source}"`，**失败也缓存 None**，不会每次按键都问 shell。设置页/动作没有图标源，仍是字母块（`tile_color` + `initial`）。
- **最近使用**：`%LOCALAPPDATA%\Winova\search-recent.json`，`[{kind, id, name}]`，kind ∈ app/setting/action。身份用稳定值（路径 / `ms-settings:` uri / `Action::tag()`），**不用 label**；`Action::from_tag` 是它的逆，`search.rs` 里有往返测试。只在**空查询**时以 `Group::Recent`（"最近使用"）出现在提示语下面，最多 3 行，解析不到的条目（卸载了 / 版本删了动作）直接跳过。执行任何项前先 `remember`，所以关机/注销这种"执行完就没进程"的也记得住。
- **点桌面不关**：根因不是 `WM_ACTIVATE` 写错，而是**本项目的窗口全是 `WS_EX_NOACTIVATE`**（桌面 `WinovaDesktopHit`、图标层 `WinovaIcon`、Dock、菜单栏），点它们根本不换前台，面板收不到 `WA_INACTIVE`。修法：`search_panel::hide()` 改为公开，在 `desktop.rs::hit_proc` 的 `WM_LBUTTONDOWN`、`desktop_icons.rs::icon_proc` 的 `WM_LBUTTONDOWN`、`app.rs::App::on_press` 开头各调一次。**没有用 SetCapture，也没有鼠标钩子**（红线）。实测：PostMessage 打 `WinovaDesktopHit` 后 `IsWindowVisible(WinovaSearch)` 由 1 变 0。
- **顺带修的**：`WM_MOUSEMOVE` 原来把 `row_at() == None` 也写进 `select(None)`，指针扫过字段或列表下方的空隙会把键盘高亮和右栏一起清空（面板改高时 Windows 会补发一条 MOVE，必现）。现在只有真的压在行上才改选择。

### 验证记录
- `cargo test --release -p winova` **115 passed**（新增 `recent_keeps_one_entry_per_identity_in_order`）；`-p muelle-shell` **87 passed**（新增 `action_tags_survive_a_round_trip`）；`cargo clippy -p winova -p muelle-shell` 这两个模块零告警（顺手把 `search.rs` 两处 `sort_by` 改成 `sort_by_key`）。
- 实测：`wx` 搜到 微信 / 微信输入法 / 微信窗口，三行都是真图标，右栏大图标 + 位置 + 快捷键芯片；空态 3 最近 + 6 动作，最后一行下方**有 9px 内边距**（用 PIL 数过墨迹行，别信肉眼，截图带 DWM 阴影边距）；暗色（`WINOVA_SEARCH_DARK=1`）同样正常。
- 端到端验过 `remember` 写盘：搜"任务"回车（命中应用"任务管理器"而不是同名动作），`search-recent.json` 立刻出现 `{"kind":"app","id":"shell:AppsFolder\\Microsoft.AutoGenerated.{…}","name":"任务管理器"}`。**注意：这一下真的起了 Taskmgr.exe（pid 20804）**，是探针副作用。
- 只有真人能验：鼠标点桌面/点 Dock（探针只能 PostMessage 到桌面窗口，不能证明真实点击路径）、拼音输入、Ctrl+Enter 提权、关机/重启/注销（用户已说可以试）。

### 仍未做（用户已把"没阴影"划掉，别再提）
- 文件搜索 / 单位换算 / 剪贴板历史（`AGENTS.md` §2.2-9 的完整形态），文件索引要 USN Journal，属于 P2.5 后半段。
- 设置页与动作的图标仍是字母块。

---

## ⭐ 当前状态速览（2026-11-28 02:20，超级搜索 UI 落地 —— 先读这一节）

### 现场
- 已构建、已在本机运行（正常参数，浅色主题）。`cargo test --release -p winova` 114 passed；`-p muelle-shell search` 10 passed；`cargo clippy -p winova` 该模块零告警。
- 新文件：`apps/dock/src/search_panel.rs`（约 1900 行）、`crates/muelle-shell/src/verbs.rs`。改动：`hotkeys.rs`（Win+S）、`app.rs`（`OPEN_SEARCH = WM_APP+14`、start/stop、两处 `set_theme`）、`main.rs`（mod）、`search.rs`（`open_windows()`、settings/actions 按分数排序、子序列阈值）、`tracker.rs`（`is_app_window` 改 `pub(crate)`）、`muelle-shell/Cargo.toml`（`Win32_System_Shutdown`）。

### 已完成
- **窗口层**：独立窗口 `WinovaSearch`（`WS_POPUP` + `NOREDIRECTIONBITMAP|TOOLWINDOW|TOPMOST`）挂在 dock 的 UI 线程，消息走 `SHOW_ASKS/THEME_ASKS/CLOSE_ASKS`（0x8000+91/92/93）——和 `control_center` 同一套架构，**没有模态循环**。材质 = `DWMWA_USE_HOSTBACKDROPBRUSH` + `CreateHostBackdropBrush` + 纯色 tint（跟 Dock / 控制中心同款 DWM 实时模糊），必须先 `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_NONE`，否则 Win11 的 Mica 会铺满整个窗口矩形。
- **形状**：半径 20 是自绘的（`SetClip` + `CreateGeometricClipWithGeometry`），因为 DWM 的圆角只有 8。窗口本身 `DONOTROUND`。
- **布局**（全部照设计稿 `G:/Coding/tmp/wx-ref/search/winova-search-v2.html`）：980 逻辑宽，字段 60、下方 1px 分隔线、左结果 643 / 右预览 336 + 1px 竖线；行高 46、图标 25、分组头 26、列表内边距 9；体高 = 内容高度 clamp(196, 452)，**顶边在打开时锁定**（`anchor`），所以打字时面板只向下长、不会上下跳。内容超长时 `viewport` 用 inset clip 裁 + 滚轮滚动 + 键盘选择自动 `reveal`。
- **数据**：应用（`installed_apps()`，**启动时后台线程预热**到 `APPS`，避免第一次 Win+S 卡几百 ms）、窗口（`search::open_windows()`，与 Dock 同一套 `is_app_window` 过滤）、设置（`search::settings`）、动作（`search::actions`）、计算（`search::evaluate`）。组序 应用→计算→窗口→设置→动作；组内上限 6/1/5/4/4。
- **交互**：`WM_CHAR` 打字（含 `pending_commit` 去重）、`VK_BACK`（空时关闭）、↑↓ 选择、Home/End、Enter 执行、Ctrl+Enter 以管理员运行、Esc 关闭、鼠标悬停选中 + 单击执行、`WM_ACTIVATE(WA_INACTIVE)` 关（140ms 武装期 + 输入法合成期不关）。IME 组字逻辑与 `launchpad.rs` 逐行同构（`ImmGetContext` / `COMPOSITIONFORM` 把候选窗放光标下）。
- **动作**：`verbs::run` —— 锁定 / 睡眠（`SetSuspendState`）/ 注销 / 重启 / 关机（`ExitWindowsEx` 前先开 `SeShutdownPrivilege`，否则静默失败）/ 静音（`status::AudioWatch` 端点翻转）/ 清空回收站 / 任务管理器 / 控制面板 / 终端（wt.exe 失败退 cmd.exe）。设置页走 `verbs::open_uri`。全部在 worker 线程执行（该线程自己 `CoInitializeEx`，因为静音要 COM），面板立刻关闭。
- **计算**：结果显示在左列（38px，强调色）+ 右栏大字（46px），Enter 把结果写进剪贴板（`CF_UNICODETEXT`）。
- **调试钩子**：`WINOVA_SEARCH_DARK=1` 强制暗色皮肤（只影响面板配色，用来截另一套主题的图）；`WINOVA_SEARCH_PROBE=1` 打印 `[search] show asked` / 打开后的尺寸、rect、行数以及所有面板错误。

### 已知缺口（下一轮再做，别当成 bug）
1. **没有阴影**。DWM 不给这种 popup 画阴影，窗口又跟面板一样大 → 没地方画。要真阴影就得把窗口放大 20–24px、里面自绘几层同心圆角矩形，代价是窗口外那圈透明区点击要自己判"算外面"。等用户拍板。
2. **行内图标是字母块**（按名字 hash 出稳定色相），不是真应用图标。接真图标要复用 `assets::Visuals` 的图标缓存 + `ICONS_READY` 消息（launchpad 有现成骨架）。
3. M1 没有文件/文件内容搜索、没有单位换算、没有最近使用历史（`AGENTS.md` §2.2-9 里那些属于后续里程碑）。
4. 空态是「提示 + 能塞满面板的动作条数（8 条）」，不是设计稿里的"最近打开"。

### 探针
`G:/Coding/tmp/search-probe.py`（`python search-probe.py <要输入的文本|open|shot> <输出png>`）：先 `CLOSE_ASKS` 再 `SHOW_ASKS`，然后逐字符 `WM_CHAR`，按 `GetWindowRect` 截窗口区域（**DIB 是 BGRA，脚本里已做通道对调**，别再去掉）。键盘用 `WM_KEYDOWN` PostMessage 验（Esc / ↓ 都验过）。**不要模拟真实输入**。截图样例：`search-empty.png` / `search-wx.png` / `search-wx-dark.png` / `search-calc.png`。

### 待真人手测
Win+S 能否唤出（钩子路径只有真人按键能验）、松开 Win 键会不会同时弹 Launchpad、输入法打拼音、点外部 / 点桌面关不关、点结果能不能开对应 app、关机/重启/注销是否真的执行（**危险，别顺手试**）、150% DPI 下的大小观感、暗色主题下的融合度。

---

## ⭐ 当前状态速览（2026-11-28 01:38，换号交接 —— 新账号第二条读这里）

### 现场
- 最新提交 `5c8f2a2`（无 explorer 生存：全屏掩码 / drop target 重注册 / MoveFileExW / park iconic / 托盘菜单不压 / z 序判据）。
- **工作区有未提交改动**：`apps/dock/src/desktop.rs`、`desktop_shell.rs`、`widgets/card.rs`、`widgets/occupancy.rs`、`crates/muelle-shell/src/lib.rs`，加**新文件** `crates/muelle-shell/src/search.rs`。都已编译过（`winova.exe` 01:23 构建，pid 6884 + guard 23832），`cargo test -p muelle-shell search` 9 项过。新账号第一件事：确认这些改动后提交，别丢。
- **机器已恢复 explorer**（pid 26900），`Progman`/`WorkerW`/`Shell_TrayWnd` 归 explorer，winova 只当 dock 层。`Win+Shift+S` 截屏已恢复。以后不要为了测试长期停 explorer —— 见下面「黑屏」条。
- 桌面有一串 `lookandlearn.com-… (2) (2) …` 副本，是前几轮 drop 到自己所在目录造出来的垃圾，**未清理**（用户桌面文件，不主动删）。

### 无 explorer 实测：四条全过，但结论是「并存档」
- 用户要求关 explorer 实测了 4 条：① fileman 拖文件到桌面空白落地 ② 点空白不闪 ③ 点空白取消选择/右键菜单/框选正常 ④ 图标壁纸不发灰 —— **全部通过**。
- 但**截屏失效**（`Win+Shift+S` 是 explorer 注册的全局热键，截图器是 UWP）、照片/设置打不开（没注册类），这是无 shell 的系统连带影响，恢复 explorer 即好，不是 Winova 的 bug。
- **结构性风险**：接管者死 = 桌面全黑，无自愈路径。WPE 壁纸窗口 `SetParent` 到我们自建的 `WorkerW`，winova 一死 `WorkerW` 销毁、壁纸跟着没，而系统已无 explorer 重建。用户就经历过一次：任务被取消 → 后台启动的 winova 被连带 kill → 黑屏，手动开 explorer 挽救。**现有 `boot_guard.rs` 只管启动失败回退，不管运行中崩/被杀**。要做「只有 1」必须先补独立看门狗（进程死了拉 explorer 或重启 winova），且启动方式不能挂后台任务。
- `HKLM\...\Winlogon\Shell` 一直是 `explorer.exe`，**从未改过**，真接管（写注册表 + 注销）未做。

### 桌面拖拽/焦点：终局修复（用户已确认「拖拽修复正常」，别再重走旧路）
这几轮烧了大量时间，根因链写清楚，防止新账号再打补丁：
1. **拖出必须由 `WinovaDesktopHit` 发起**（见 22:50 节，硬约束）。命中层是全屏 layered 窗口，图标上收到真实 `WM_LBUTTONDOWN`。
2. **按下绝不能碰前台**：早期 `press()` 第一行 `grab_keyboard()` → `SetForegroundWindow(全屏命中层)` 把用户应用顶掉 + `AttachThreadInput` splice 用户线程 + `SetFocus` 指到无输入框的层 → 用户点窗口打不了字；而且 attach 期间 `GetAsyncKeyState` 与物理键不一致，触发 `WM_MOUSEMOVE` 的「键已松放弃 press」兜底 → `[hit] drag` 一次都没有，拖拽退化成桌面内轮询挪图标。现已改成：按下只 `SetCapture`；放弃 press 的唯一判据是 `GetCapture() != hwnd`（删掉基于键盘状态的兜底）；快捷键（F2/Delete/Ctrl+A/Ctrl+Shift+N）走 `DESK_ACTIVE_UNTIL`（点桌面后 6s 内有效，点任何别的窗口立刻清零），全程不要前台。
3. **`SetForegroundWindow` 会顺带把窗口提到 z 序顶端**：抢前台后必须**立刻** `reseat_hit()` 插回原位，才能进 `DoDragDrop`；放在 `DoDragDrop` 之后就晚了 —— 整个拖放期间全屏命中层都在最顶，OLE 每次命中都返回它自己，drop 全落回桌面（日志特征：`[drag] drop under=WinovaDesktopHit`、`[drop] transfer 1 -> ...Desktop as 2`）。拖完还要 `HIT_RESTORE_FG` 把前台还给原窗口（浏览器自己激活的情况不覆盖）。
4. `desktop_shell::drop_transfer`：目标目录 == 源目录直接跳过，否则拖到桌面空白会造 `(2)` 副本。
5. 诊断入口：`WINOVA_DRAG_DIAG=1 WINOVA_DRAG_LOG=G:\Coding\tmp\winova-drag.log` 启动。关键行 `[hit] down` / `[hit] drag` / `[drag] start` / `[drag] drop under=` / `[drop] enter` / `[drop] transfer`。采样脚本 `G:/Coding/tmp/mon.py`（拖拽期间逐 0.12s 记 hit 的 z 序+光标下窗口+前台）。**查问题先读日志，不要再猜。**

### 系统占用环：用户说「算了，不搞环了暂时」，别再动
- 现状：`gap` 从 `side*0.0095` 改到 `0.0145`（213px 卡片 2px→3px），`card::annulus()` 从 920 段折线改成**四段三次贝塞尔真圆弧**（`bezier_to`）。
- 沿半径逐像素扫过：**不存在比 track 更暗的描边像素**，最暗就是 track 本色，外缘只有 1px 抗锯齿过渡。用户看到的暗边是马赫带（亮暗硬交界的视觉错觉）。唯一能压的办法是提亮 track 色 10~15%（CPU 暗红 `#7A1C36`），那是设计色，未改。**此话题已关闭，不要再主动提。**

### 超级搜索（P2.5 M1）：设计稿定 + 数据层完成，**UI 窗口层未开工 —— 这是下一步**
- **用户已拍板**：参考 Apple Spotlight，**弹出一个窗口**，毛玻璃用项目统一效果（`DWMWA_USE_HOSTBACKDROPBRUSH` + tint，跟 Dock / 控制中心同款 DWM 实时模糊，**不是 CSS 模糊、不是快照**）；**屏幕居中**；**双栏 980**（左结果 + 右预览栏）；用户明确「都没毛病」。
- 设计稿：`G:/Coding/tmp/wx-ref/search/winova-search-v2.html`（382 行，底部按钮可切深/浅、单栏/双栏、空态/搜索/计算；默认 `class="dual"` + `data-state="query"` + flex 居中）。**设计稿在 G 盘 tmp，不在仓库，换机器要复制。**
- 数据层已完成：`crates/muelle-shell/src/search.rs`（600 行，已在 `lib.rs` 注册 `pub mod search`，9 项单测全过）。API：`Item` / `Group`（apps/windows/settings/actions/calc）/ `Action` / `settings(query)` / `actions(query)` / `score(name, query)` / `initials(name)` / `evaluate(text)` / `format_value(f64)`。
  - **拼音首字母不引第三方库**：`WideCharToMultiByte(CODEPAGE(936))` 取 GBK 码 + 一级字库区间表（`微信→wx`、`计算器→jsq`、`Visual Studio Code→vsc`）。windows 0.62.2 的签名注意 `PCSTR` 参数要 `None::<PCSTR>`。
  - 打分：完全相等 > 前缀 > 词首 > 拼音/缩写 > 子串 > 宽松子序列。
  - `evaluate()` 手写递归下降：`12*8+3`、`2^10`、括号、一元负号、`0x63`、`0b1010`；除零/残缺返回 None，判断从严（中文词不会被当公式）。
  - 设置页 18 条、系统动作 10 条，中英文关键词都带。
- **下一步窗口层**：复用 `apps/dock/src/launchpad.rs` 的骨架（它已有窗口类、IME 输入 `WM_IME_*`、查询过滤），换成「输入行 + 分组结果列表 + 右预览栏」；热键在 `apps/dock/src/hotkeys.rs` 加 `WinCombo::Search`（现有 Win+D / Win+E 同路径）；数据源 M1 五类：应用（`installed_apps()` + `launcher::open()/activate()`）、计算（`search::evaluate`）、设置（`search::settings`）、窗口标题（`EnumWindows`）、系统动作（`search::actions`）。**无索引**。范围在 `AGENTS.md` §2.2-9 与 `docs/roadmap-solo-shell.md` P2.5；**Win+M 明确不做**。
- 用户偏好（反复强调）：只改点名的东西、不顺手优化；拍板的数值当常量；视觉每步停下给他看；出图正文压三五行；**不要模拟鼠标键盘**（`SetCursorPos`/`SendInput`），验证走 PostMessage 探针。

### 构建坑（这轮被坑了三次）
- `cargo build ... 2>&1 | tail` 的退出码是 `tail` 的，**不是 cargo 的**。必须 `echo "EXIT=${PIPESTATUS[0]}"`，否则会把编译失败当成功、把旧 exe 当新构建。
- `winova.exe` 正在运行时链接报 `os error 5` 且不更新产物 → **先 `Stop-Process -Name winova -Force`，再 build，再启动**。
- 排查过「改了没生效」，最后发现是上面两条叠加，不是代码问题。
- G 盘空间紧，`cargo check` 可用 `CARGO_TARGET_DIR=/d/target-advancedui`；release 走默认 `target/release`。

---

## ⭐ 当前状态速览（2026-11-27 22:50，**桌面拖拽这条线的最终结论，先读这一节**）

### 22:50 桌面图标拖出：换成真实命中窗口后彻底修好；桌面现在也是 drop 目标

**这是一条硬约束，后来的人不要再往旧路上走：桌面图标拖出必须由 `WinovaDesktopHit` 发起。**
绘制层 `WinovaDesktop` 是 `WS_EX_LAYERED | WS_EX_TRANSPARENT` 全屏穿透窗口，**永远收不到真实 `WM_LBUTTONDOWN`**，
输入一直靠 16 ms `GetAsyncKeyState` 轮询。所以过去拖出只能"事后补 capture"：临时建一个 1×1 宿主窗口、
`AttachThreadInput` 抢前台、`SetCapture`、再 `DoDragDrop`。这条路**修了七八轮都修不好，且修不好是必然的**：

1. 那个源窗口不是真实窗口；Chromium 系（Edge / Chrome / Electron）在 `IDropTarget::Drop` 里判断"自己是否被正常激活"，
   伪前台不算数 → 数据收下、标签页建好，然后挂着不动，用户看到的就是"拖完要点一下浏览器才进去"。
2. `AllowSetForegroundWindow(ASFW_ANY)` 在日志里**每一次**都是 `0x80070005 拒绝访问`，从头到尾没成功过一次。
3. fileman 从来没这个问题 —— 它是真实窗口。**这个对照实验是唯一能一步二分出根因的**，之前一直没做，白烧了七八轮。

**现在的结构**
- `create_hit_window()` 建 `WinovaDesktopHit`：全屏 per-pixel-alpha layered 窗口，只在图标 cell 里 alpha=1（1/255 黑，
  肉眼不可见），空白处 alpha=0 → Windows 按像素 alpha 做命中测试，自动穿透到壁纸。绘制层一个像素都没改。
- 图标上的按下是真实消息：同一个 `WM_LBUTTONDOWN` 里清 `NOACTIVATE`、`SetForegroundWindow`、`SetFocus`、`SetCapture`，
  移动超 `DRAG_START` 且离开桌面范围时在这个消息里直接 `DoDragDrop`。与 fileman 逐行同构，不抢任何前台。
- 1×1 宿主、`bring_to_front`、`shadow` 式的假前台补丁**已从拖出路径移除**；本地图标重排仍在轮询里，只有"离开桌面"的手势才进 OLE。

**桌面作为 drop 目标（P3 前置，本轮做完）**
- 原来的 `DesktopDrop`（`desktop.rs`）注册在**绘制层**上，而绘制层穿透 → Shell 命中测试永远返回不到它，
  那段代码**从来没被真实调用过一次**。之前"拖到桌面能落地"全是 explorer 的 `Progman` 在接。
- 现在：`DesktopDrop` 去掉 `hwnd` 字段，改用 `WINDOW` 静态量找绘制窗口发 `WM_REFRESH`；单实例放
  `thread_local DROP_TARGET`；`attach_drop_target(hwnd) -> Option<IDropTarget>` 可重复注册（OLE 每次自己 AddRef）。
- 注册点三处：`WinovaDesktopHit`（拖到图标上）、自建 `Progman`、自建 `WorkerW`（后两个仅 explorer 不在时存在，
  `app.rs` 里 `DesktopHost::create_if_absent()` 成功后调 `crate::desktop::attach_desktop_drop`）。
  `WorkerW` 不可省：WPE 的 `WPEDesktopDX11Window` 是外部进程窗口，OLE 会沿父链找最近注册了目标的祖先。
- `WM_DESTROY` 现在 revoke 并销毁 hit 窗口（之前从不销毁，`GWLP_USERDATA` 会留成悬垂指针）。
- 启动日志（`WINOVA_DRAG_DIAG=1`）应有：`[drop] target registered on WinovaDesktop` / `WinovaDesktopHit`。

**顺带修掉的两个 z-order bug（与本条独立，但同源）**：`WM_ITEMS`（每次桌面刷新：换壁纸/文件增删/首次加载）
和 `reassert_now` 里的 `ShowWindow` + `SWP_SHOWWINDOW` 会把全屏层顶到 z 顶部，导致"图标签和小组件浮在其它窗口上面"。
现在只在确实不可见时才 Show，并统一插回"紧贴 anchor 之上"（`GetWindow(anchor, GW_HWNDPREV)`）。

**验证**：`cargo test --release -p winova` 112 passed；真人手测通过 —— 桌面拖到 Edge 直接切过去建标签页、
桌面拖到 fileman 能落地、fileman 拖到桌面图标上能落地。`Progman`/`WorkerW` 那两处注册**在 explorer 还活着时无法实测**，
等 P3 真接管时一起验。

**explorer 完全退出：没做（现状是"并存"档）**。本机实测 `HKLM\...\Winlogon\Shell = explorer.exe` 原值未改、
`HKCU` 无 `Shell` 值、`%APPDATA%\Winova\shell-original.json` 不存在 → 一次真接管都没装过。
已具备的只是安全网（`--shadow` 影子模式 / `boot_guard` 连续 3 次失败回退 / `--restore-shell` 一条命令回滚）。
真接管要按顺序：① 上面这条 drop target（已完成）② 无 explorer 环境的真实长稳（托盘 / Alt+Tab / Win 键 /
work_area / 通知中心从没在真正没有 explorer 的机器上连续跑过）③ 才轮到写 `HKLM\Winlogon\Shell` + 注销重登。
黑屏自救：`Ctrl+Shift+Esc` → 运行 `winova.exe --restore-shell`。

## ⭐ 当前状态速览（2026-11-26 22:10，换号后先读这一节）

### 22:10 五个 bug 修复 + 启动台换图（已构建、已在本机运行，未提交）
- **小组件点名崩溃**：`crash.log` = `RefCell already borrowed`。是**同步重入**：`SetCapture` 同步发 `WM_CAPTURECHANGED`、`SetWindowPos` 同步发 `WM_WINDOWPOSCHANGED`，窗口过程在外层借用未释放时又 `borrow_mut` → panic → abort。新增 `widgets::with_host()`（`try_borrow_mut`，重入消息丢弃），所有 wndproc 分支改用它。验证：`G:/Coding/tmp/widget-press.py` 连点 5 轮 + `WM_DISPLAYCHANGE` 全量 relayout，无新崩溃记录。
- **Win+E / Win+D 卡键**：`hotkeys.rs` 的 `WIN_DOWN` 靠钩子自己记，漏一次 Win 抬起就永久为真。改为 `win_modifier()` 每次用 `GetAsyncKeyState` 校正，不一致即清零。
- **全屏调音量被踢回桌面**：不是抢焦点（HUD 早已 `WS_EX_NOACTIVATE`），是独占全屏下任何窗口显示都会让 DWM 退出全屏。`hud::show()` 开头 `fullscreen_app()`（`SHQueryUserNotificationState`）命中全屏/演示就不显示。
- **断网图标**：`net_off` 原为 iconoir `wifi-off`，改成自绘「地球+斜杠」，脚本 `scripts/bake-disconnected.py`（无赤道线，18px 才不糊）。
- **启动台图标**：`sample/launch-pad.png` → `apps/dock/assets/launchpad.bin`（192² BGRA），`gfx::start_brush` 用 `canvas.image`。**抠白底试过，失败**：柔光太宽，白底一去九格融成一团并出灰边；最终保留白底 + 0.225 圆角 + 调色（`scripts/bake-launchpad.py`，`calm` 档）。旧的自绘「面板+青条」已删。
- 五个改动 `cargo test -p winova` 112 passed；`--guard` 子进程是 boot_guard，不是崩溃残留。
- **待真人测**：Win+E/Win+D 是否不再卡、全屏游戏里调音量、网线拔掉时的图标、点了卡片后的拖动手感。

## ⭐ 当前状态速览（2026-11-26 21:35）

### 21:35 音乐卡占位图标换成 `sample/note.svg`；修掉 `fill_shape` 的变换 bug（已构建、已在本机运行，未提交）
- **图标**：`widgets/music.rs` 新增 `NOTE` 常量——`sample/note.svg` 的唯一闭合轮廓，把原 view box（589.18×860.47，`translate(-236.58,-86.1)`）的平移折进坐标、整体缩放到 24 单位盒（宽 16.44、高 24、水平居中），交给 `canvas.shape()` 缓存成几何体，`fill_shape` 填充。**不再用椭圆+两条线手搓**；空状态高度 `0.36*side`、色调 `faint.with_alpha(0.36)`，无封面占位 `0.56*cover`、`0.38`。
- **真 bug（重要）**：`muelle-canvas::fill_shape` / `stroke_shape` 原来 `SetTransform(place(bounds))` **替换**了当前变换，把 atlas 偏移和显示缩放一起丢掉 —— 表面只要不是图集第一格，字形就画到 surface 之外（同一份代码时好时坏，本轮就是被这个坑了两小时）。已改为 `SetTransform(&(place(bounds) * saved))`，与 `draw()` 的缩放/偏移复合。**影响所有用 `Ico` / `fill_shape` 的地方（fileman 图标在内）**，值得回归看一眼。
- **调试钩子**：`WINOVA_MEDIA_NONE=1` 让音乐卡停在空状态，方便看占位图标。
- **验证**：`cargo test -p winova` 112 passed、`-p muelle-canvas` 5 passed；连续两次重启截图 glyph bbox 完全一致（80,46)-(132,123)。

## ⭐ 当前状态速览（2026-11-26 20:50）

### 20:50 天气卡重写为图层化天空；性能三档落地（已构建、已在本机运行，未提交）
设计稿 `G:\Coding\tmp\wx-ref\widgets\gen3.py` 的十二态**全部照数值移植**，不再画图标：
- **卡片**：天空三档渐变 + 日盘/光晕/月牙 + 软云 + 雨线/雪点/雾带/闪电，颜色与半径全取自 `gen3.py` 的 `STATES` / `CLOUD_CFG`。文字按设计稿排版：城市左上 11u、温度 46u 左下（度号 20u 抬高）、天气词 11u 右下 68% 透明度；最高最低/湿度/风向**已删**（设计稿不显示），QWeather 只请求 `/v7/weather/now`。
- **图层与动画**：`widgets/weather.rs::Layers`，每层一张 `Canvas` 烘焙一次，`SpriteVisual` + `CompositionScalarKeyFrameAnimation`：云 `Offset.X` 46–78 s 一圈（2 倍宽+±158 环绕，无缝）、雨 `Offset.Y` 3.2/5 s、雪 26 s、闪电 `Opacity` 9 s 双闪。**实测动画期 CPU 0 ms / 6 s**，静止 0 帧。
- **结构变化**：`Widget::create` 改为先建 root 再建 Kind（天气要把图层插在文字 sprite 之下）；新增 `Kind::resize(&Look)`（创建时调一次、`WM_DISPLAYCHANGE` 再调）；`Look` 加 `scale`。
- **画布新增**：`muelle-canvas` 的 `Paint::Radial`（`Radial{stops,center,radius}`，按矩形比例）——设计稿的 `feGaussianBlur` 全部用径向衰减代替。
- **性能三档**：`apps/dock/src/effects.rs` + `muelle-config::Effects{Auto,Full,Lite}`；`effects::blur()` 替换 8 处 `glass_blur`（dock/menubar/控制中心/HUD/面板）。lite 档天气不建动画层，雨雪云烘进天空；`reduce_motion` 关闭时同样静态。**两个开关正交**：tier 管预算、motion 管时间轴，auto 判定不读系统动画开关。
- **验证**：`cargo test -p winova` 112 passed（含 12 态映射）；截图 `G:\Coding\tmp\wx-{clear,hrain,nclear,lite}.png`；lite 两帧 diff=`None`、full 两帧明显位移。
- **调试钩子**：`WINOVA_WEATHER_SCENE=<key>` 强制状态（`clear pcloud cloudy over ldrizzle lrain hrain thunder fog snow nclear ncloud`）。
- **未做**：阴影/缩略图帧率未随 lite；云漂移速度、闪电频率待用户看片拍板；设置面板 exe 未重编（dist 已构建）。

### 19:47 小组件改版：五张正方形卡、可拖动、可记忆（提交 `10842cc`，已构建并运行）
用户给了新参考图（`C:\Users\Administrator\Desktop\未标题-1.png`）并在过程中追加三条指令，全部照做：
1. **完全按参考图**：环的轨道提亮（CPU `#7A1C36`、RAM `#2F6B0C`、SSD `#114E70`），弧更亮（`#FF2A6D` / `#92E800` / `#14A0DC`），文字仍各自的深一档（`#E12C64` / `#63AC00` / `#2B9FD4`）；字距用 `tracking`（1.4% em）；比例按参考图量出来的 ratios（角半径 0.093S、环外径 0.415S、环心 y=0.305S、行首 0.641S、行距 0.102S、字号 0.094S）。
2. **圆环靠左对齐**：环左边缘 0.064S（比文字 0.093S 更靠左），不是居中。
3. **时钟不要底板**：窗口仍是正方形，圆形表盘直径 0.97S 直接铺满，日期去掉（菜单栏已有日期）。
4. **天气改成正方形**，长条卡作废。

- **网格**：菜单栏底 → dock 顶之间正好排 4 个正方形（`grid()`：`side=(h-3*gap)/4`，gap 16，右边距 24）。两列 × 四行，本轮 5 张卡占前三行（占用/时钟、日历/音乐、天气）。
- **结构**：`apps/dock/src/widgets/`（`mod.rs` 宿主 + `card.rs` 共用绘制 + `clock` / `occupancy` / `calendar` / `music` / `weather`）；旧 `widgets.rs` 删除。
- **交互（必须真人测）**：每张卡一个窗口（`WinovaWidget`），`WS_EX_LAYERED|NOACTIVATE|TOOLWINDOW`，**不再有 `TRANSPARENT`**（要点得动）。按下记 press，移动超 4 px 变拖动（SetCapture），松手吸附到最近空格并写 `%LOCALAPPDATA%\Winova\widgets.json`；`WM_CAPTURECHANGED` 丢弃拖动。音乐卡三个按钮可点（走 SMTC）。
- **两个新坑**：① QWeather 强制 gzip（`Accept-Encoding: identity` 也压），reqwest 必须开 `gzip` feature，否则 `text()` 是乱码、JSON 解析必失败；② DirectWrite 字距只在 `IDWriteTextLayout1::SetCharacterSpacing`（要 `cast` 过去 + `DWRITE_TEXT_RANGE{0, u32::MAX}`），`IDWriteTextLayout` 上没有。
- **天气数据**：`ip-api`（http，`lang=zh-CN`）定位一次写 `%LOCALAPPDATA%\Winova\weather.json`（可手改经纬度）；QWeather `/v7/weather/now` + `/3d`，JWT 用 `%APPDATA%\Winova\qweather.json` 里的 Ed25519 私钥（PKCS#8 后 32 字节当 seed），每次刷新重签。抓取在独立线程 + mpsc，断网只维持旧数据不阻塞 UI。
- **健壮性**：`WM_DISPLAYCHANGE` 重算网格并 `Canvas::resize` + 换 brush（否则尺寸变化后画在小表面上）；主题切换 `restart()` 重建；网格满时保持原格；天气线程随 widget 析构置 stop。
- **测试**：`cargo test --release --bin winova widgets::` 3 passed（吸附/无空位/图标码映射）；clippy 该模块零告警。
- **未验证**：拖动、吸附、点播放按钮、锁屏解锁、多显示器缩放——**全部需要真人手测**（禁止模拟输入）。

### 18:58 桌面小组件第一批落地：时钟 + 系统占用（已构建、已在本机运行）

### 18:58 桌面小组件第一批落地：时钟 + 系统占用（已构建、已在本机运行）
用户说「直接开工小组件」，并给了三条改动：占用显示百分比、硬盘显示使用状态、时钟黑白对比加强；随后又发参考图要求「整条暗色 + 当前位置亮色 + 文字各自颜色 + 硬盘改为读写使用率 + 纯白卡片不要模糊」。
- **新文件**：`crates/muelle-shell/src/resources.rs`（采样）、`apps/dock/src/widgets.rs`（窗口与绘制）。接线：`main.rs` 加 `mod widgets`；`app.rs` 启动时 `widgets::start`、`sync_hud_theme` 里 `widgets::restart`、退出 `widgets::stop`。
- **数据**：CPU = `GetSystemTimes` 两次差分；RAM = `GlobalMemoryStatusEx.dwMemoryLoad`；**硬盘 = PDH `\PhysicalDisk(_Total)\% Disk Time`（读写活动率，不是空间占用）**；SSD/HDD 标签 = 卷的 seek-penalty（`IOCTL_STORAGE_QUERY_PROPERTY`）。
- **窗口**：类名 `WinovaWidgets`，`WS_EX_LAYERED|TRANSPARENT` → 目前**点击穿透**（面板交互没做，要做交互必须去掉 `TRANSPARENT`）。`HWND_BOTTOM` 压在最底层（比 `WinovaDesktop` 高一层、比图标低），不抢焦点不抢桌面点击。无 owner，桌面层重建不会带走它。位置：右边距 20、菜单栏高度 + 18。
- **尺寸/配色（拍板值，别顺手改）**：时钟 160（盘心 (80,72)、R=62），占用卡 260×260 纯白 `#FFFFFF`、圆角 24、无模糊无 Mica；外 CPU / 中 RAM / 内存储，环宽 13.5、间隙 2.6、端点直切；行文字 17.5 semibold，`CPU 24%` 这种一行。颜色：CPU `#E0245E` / 轨道 `#4A1220`；RAM `#74B500` / `#1F3A0A`；SSD `#1796D2` / `#0B2A3A`；文字用各自的亮色，红色告警规则作废（用户最新指令优先）。
- **时钟对比（用户要求「黑更黑、白更白」）**：浅色盘数字 `rgba(0,0,0,255)`、次要刻度 205、分针 240；深色盘数字 `rgba(255,255,255,255)`、次要刻度 210、分针 255。关键刻度/数字/时针仍红（浅 `#C0341F` / 深 `#E2553F`）。
- **踩的坑**：① `IOCTL_STORAGE_QUERY_PROPERTY` 写成 `0x2D140`（少一位）→ 一律 `ACCESS_DENIED`，正确值 `0x2D1400`；② `STORAGE_PROPERTY_QUERY` / `DEVICE_SEEK_PENALTY_DESCRIPTOR` 必须 **12 字节**（尾部补 3 字节对齐），按 9 字节传驱动回 insufficient buffer；③ 环用逐段 `line()`（1° 一段）会出**摩尔纹/梳齿**（用户当场截图骂），必须改成**环形带多边形填充**（0.5° 一步）；④ 占用卡若用 `theme.card_fill` 会带来 host backdrop 毛玻璃，用户明确要纯白，改用普通 `ShapeVisual` 填充。
- **验证**：`cargo test --release -p muelle-shell` 75 passed；写盘负载下 SSD 从 0→26% 截图（`G:/Coding/tmp/widgets-io.png`），最终版 `G:/Coding/tmp/widgets-final.png`。注意本机 C 盘已 99.2% 满——那是空间，和这个读数无关。
- **未做/未验证**：音乐、天气、组件面板（点按还是拖动落位用户还没拍板）；PDH 计数器被禁用的机器上 SSD 恒 0（`None` 时按 0 显示）；多显示器/缩放只按主屏 + `GetDpiForWindow`；1 s 定时器的长期 CPU 占用未测。

### 17:55 换号交接（本轮只改交接文档，无新提交）
用户又要换 WorkBuddy 账号。**最新提交是 `caab5f5`**（P5 IFEO + Fileman `/select,` 可见性修复；12:25 节详述），不再是旧交接里写的 `b451615`。工作区唯一未跟踪项仍是 `sample/`（11-24 就存在，来源不明，**未提交未删除**）。
- **代码侧**：12:25 之后到 17:55 之间**没有新增提交、没有新的构建、没有新的真人手测**；01:20 / 12:25 节的待办与坑全部有效。
- **设计侧（本轮全部工作，未写一行产品代码）**：桌面小组件设计稿定稿，见下一节；用户反复强调「别开工」，**新账号不要自作主张开始写 `weather.rs` / `widgets.rs`**。
- 下一账号第一动作：`git log --oneline -1` 确认提交 → 读下面「桌面小组件」节 → 按 01:20 / 12:25 节与 `2026-11-26.md` 的待办推进。**禁止模拟鼠标键盘**；只改用户点名的东西。

### 桌面小组件：设计稿定稿，实现未开工（13:50–14:07）
- **文件**：`G:/Coding/tmp/wx-ref/widgets/winova-widgets.html`（82 KB，14:07；内嵌 SVG，无外链图片）；生成脚本 `G:/Coding/tmp/wx-ref/widgets/gen3.py`（改参数重跑即可）。当前 WorkBuddy 右侧面板就开着这个 HTML。
- **方向**：不参考任何现有组件（Übersicht / Weather-Cal / Rainmeter / mixj / Pluvia 全部弃用），按自己的规范设计。天气定**纯绘制无地标**版。共用图标网格。
- **用户红线（这轮被骂多次，逐条照做）**：
  1. 只改他点名的东西，**不要顺手优化**；没提的冲突不存在。拍板过的数值 = 常量。
  2. 时钟：**刻度和数字都要**（12 刻线 + 1–12 数字），圆形纯色底，深浅两套；关键刻度 12/3/6/9 与时针红 `#D8412F`，分针浅灰 `#E6ECEA`，无秒针；**不要渐变、不要高光边**。
     - ⚠️ `gen3.py` 第 300 行的说明文字还残留「只有一道 1 px 的高光边」——那是旧描述，实际绘制代码（221–255 行）没有描边也没有渐变，**别照着说明把高光边加回来**。
  3. 系统占用：**正方形**、内容全贴左；上方粗同心环（外 CPU / 中 RAM / 内 SSD，环宽 14、间隙 2.6、**端点直切 butt**）；下方**只有 CPU / RAM / SSD(HDD) 三行文字，没有进度条**；存储标签按磁盘类型切换；红只给 >90%。
  4. 音乐：**正方形**，保留上一首 / 播放 / 下一首；封面方形（唯一有边界的元素，2×2 用 `flex:0 0 auto` 否则被压成竖条）；进度条直端，不要圆端点。
  5. 天气：低饱和高明度；卡片内元素**不要清晰边界**（天空 / 圆环 / 封面除外）；小组件只显示天气，异常才提醒，详情点开；12 态（晴 / 少云 / 多云 / 阴 / 小雨 / 中雨 / 大雨 / 雷雨 / 雾 / 雪 / 晴夜 / 多云夜）。阴天靠天空压暗 `#7A878A`，**不能用加白表示阴**。
  6. 组件面板也要做（交互还没定：点按填空位 vs 拖动落位，需用户确认）。
- **动效技术栈结论**：不引 wgpu / D3D shader。天光 24 档散射色 LUT 每 15 min 换一次；云 = 3 层可平铺 fbm 位图走 `IDCompositionVisual` + `IDCompositionAnimation` 正弦平移；雨雪 = 2~3 层可平铺粒子贴图纵向滚动；雷 = 阶跃 opacity 80ms。全部由 DWM 合成线程求值，静止时 CPU 0（`WaitMessage` 阻塞）。逐帧粒子 / 体积云不做，与「空闲 0ms」立项前提冲突。
- **数据层**：Open-Meteo 默认（无 key）；和风可选，JWT/EdDSA 新鉴权，凭据已写在 `%APPDATA%\Winova\qweather.json`（host `nn5khxwkb6.re.qweatherapi.com`，字段 `host`/`kid`/`iss`/`sub`/`privateKeyPem`），实测 `/v7/weather/now?location=101010100` HTTP 200。依赖 `ureq` + `ed25519-dalek` **还没加**。
- **标题栏接管**：用户拍板 A 方案「能考虑，做」——`DWMWA_WINDOW_CORNER_PREFERENCE` / `DWMWA_CAPTION_COLOR` / `DWMWA_BORDER_COLOR`，**尚未开工**。
- **P2.5 M1 来源澄清**：用户问过「M1 是谁让你做的」——是他自己 11-25 23:05 拍板的路线，写进 `AGENTS.md` §2.2-9 与 roadmap P2.5。M1 = 应用 / 计算 / 设置 / 窗口 / 系统动作（**无索引**）；M2 USN、M3 Windows Search 内容、M4 剪贴板 / 别名。**不是完整 Spotlight**：Spotlight 还有单位 / 货币换算、世界时钟，M1 只做计算。P2.5 整体用户明确跳过，别自作主张开做。
- **不做 Win+M**（用户明确）；通知点击当前会删掉对应通知（`RemoveNotification`），用户已知悉。

### （历史）11:55 换号：当时无新代码、无新验证
用户再次换 WorkBuddy 账号。自 01:20 交接（当时最新提交 `b451615`）以来**没有新提交、没有新的真人手测结果**；此后 12:25 已有 `caab5f5`，见上。
- 工作区唯一未跟踪项是 `sample/`（11-24 就存在，来源不明，**未提交未删除**），别当成新东西。
- 本轮只更新交接文档（`HANDOFF.md` / `.workbuddy/memory/`），无代码改动。

### 12:25 P5 IFEO 落地（默认不装）、`/select,` 修可见性、资源采样

- **IFEO 接管 `explorer.exe /select,` 已实现，但没有自动装**（`crates/muelle-shell/src/file_assoc.rs`）：
  - `install_ifeo` / `restore_ifeo` / `ifeo_current` / `ifeo_is_ours`，写 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe` 的 `Debugger`，备份 `%LOCALAPPDATA%\Winova\ifeo-original.json`（只存 `debugger` 一项）；回退删的是**值**不是键，不会毁掉机器上别的 image 选项。
  - 命令：`--install-ifeo` / `--restore-ifeo` / `--ifeo-status`；`--restore-shell` 顺带还原它。写 HKLM 失败时**删掉刚写的备份**再报 `Denied`，不留脏状态（实测非管理员输出「hacen falta permisos de administrador…」，备份文件不存在）。
  - `apps/fileman` 新增 `debugger_arguments()`：debugger 形态是 `"<fileman>" "<explorer.exe>" <原参数…>`，丢掉开头 image 路径，其余原样解析；4 个单测。
  - **实测**：`winova-fileman.exe "C:\Windows\explorer.exe" /select,G:\Coding\tmp\ifeo-test\shellcopy.exe` → 窗口开在 `G:\Coding\tmp\ifeo-test`，该行有选中底色，底栏「1 个项目 · 1 已选」。
  - **为什么不装**：装上后机器上任何 `CreateProcess("explorer.exe")` 都会变成启动 fileman，包括用户真想打开资源管理器的时候。原打算用「复制的 explorer.exe 改名启动」放行，**实测立刻退出**（Explorer 发现已有 shell 实例就把命令行转交过去，返回码非零、无窗口）。放行需要 `NtCreateUserProcess` 级绕过，成本高且当前权限下无法实测。所以 IFEO 归**接管模式**（那时 explorer 本来就不该起来），详见 `docs/roadmap-solo-shell.md` P5。
- **修 `/select,` 选中项在视野外**：`select_entry()` 原来只 `sync_scroll()`（更新行数），不滚动到目标；文件排在目录后面时选中项在屏幕外，看起来像没反应。现在补 `reveal_row(index)`。
- **资源采样**：新增 `scripts/perf-probe.ps1`（只读，`-Seconds 45`，输出 markdown 表）。2026-11-26 12:15 并存快照：explorer 侧 4 进程 **1048.6 MB WS / 698.3 MB private**（explorer 569.1 是两个实例 + SearchHost 168.2 + StartMenu 179.9 + ShellExperience 131.5）；Winova **23.9 MB WS / 126.1 MB private**（主进程 18.8 + guard 0.68）。空闲 CPU 两侧都 < 1% 单核（Winova 启动后 2 分钟累计 1.36 s）。数据已写进 `docs/roadmap-solo-shell.md` 资源预算表。
  - 注意：这次 `winova.exe` 曾不在运行（桌面由 explorer 接管），测 Winova 侧时手动启动过；现在已恢复正常参数运行（`WinovaWindow` 可见）。
- **顺手修**：`apps/fileman/src/main.rs` 两处 `&[path.clone()]` → `std::slice::from_ref(path)`（clippy `cloned_ref_to_slice_refs`，rust 1.98 新增 lint，不是本轮引入）。
- **未验证**：真正装 IFEO（需要管理员 + 用户点头）；`--restore-ifeo` 在真装过的机器上的回退；冷启动耗时（需要给外壳加启动时间戳）。

### 01:20 P3 / P5 / P6 / P4 全部落地（跳过 P2）

提交：`e541423` P3 → `c1a5f2f` P5 → `681520a` P6 → `ceeb6e1` P4。测试 69 passed。

- **P3 workarea**：新增 `muelle_shell::work_area`。explorer 在 → 一个字都不写（`forget`）；不在 → `SPI_SETWORKAREA` 自己写「菜单栏高 + dock 条高」；退出时 `release` 还整屏。菜单栏高度现读 `GetWindowRect(WinovaMenuBar).bottom`。`WM_DISPLAYCHANGE` 单独一支，先 `DesktopHost::fit_to_screen()`（新加）再刷新。硬判据：把 workarea 重置成满屏 + 无 explorer 重启外壳 → 自动回到 `[0,28,1920,997]`，最大化窗口客户区停在 997；优雅退出回到满屏。分辨率 1080p→900p→1080p 壁纸不黑。
- **P5 文件夹接管**：`muelle_shell::file_assoc` 写 `HKCU\Software\Classes\{Folder,Directory}\shell\open\command` → `"winova-fileman.exe" "%1"`，备份存 `assoc-original.json`，`--restore-assoc` 删键即恢复机器值。Fileman 新增 `/select,<file>`（打开父目录并选中）和 `::{CLSID}` 回退给系统。**已安装在本机**（指向 `target
elease`），重装命令 `winova.exe --install-assoc`。用 shell 的 start 打开目录仍会走 explorer（它对目录有专门处理），ShellExecute / 双击已接管。
- **P6 安全网**：影子模式 `--shadow on|off|status`（守护每 5 s 杀 explorer 并记录拉起者，`%LOCALAPPDATA%\Winova\shadow.log`）；`boot_guard` 记 `boot.json` 失败次数，20 s 稳定清零，`--guard-shell` 遇 3 次直接回退不等 90 s。**修掉会锁死用户的 bug**：`--restore-shell` 原来因 HKLM 拒绝访问整体中止，导致 HKCU 一直指着 Winova；现在值本来一致就当成功。黑屏自救：`Ctrl+Shift+Esc` → `winova.exe --restore-shell`。
- **P4 通知中心**：裸 exe 的 `UserNotificationListener` 在本机 `Allowed`，`GetNotificationsAsync` 直接拿到 30 条真实通知——**不需要 MSIX 身份包**（原判断作废）。新增 `muelle_shell::notifications` + `apps/dock/src/notification_panel.rs`（窗口类 `WinovaNotifications`，菜单栏时钟打开，`WM_APP+77` + anchor_x）。点一条/全部清除都会 `RemoveNotification`，不会下次又冒出来。
- **QoL**：GUI 子系统下 `println!` 全丢 → main 里 `AttachConsole(ATTACH_PARENT_PROCESS)`，恢复类命令终于有输出。
- **磁盘**：G 盘曾只剩 7 MB 导致构建失败，已删 `target/debug`（11 GB 纯编译产物）。目前约 11 GB 可用。

### ### 00:30 托盘点击真根因：Electron 只认「按下」，重复图标是失效记录（代码已改，等真人复验）
用户复验：「所有托盘左键都是废的，右键只有 wallpaper 跟 steam 有用，wallpaper 有两个重复图标」。

- **真根因（Electron 源码 + 实测双证）**：`shell/browser/ui/win/notify_icon_host.cc` 的托盘宿主窗口是**纯 v3 语义**——`wParam` 是 icon id，`lParam` 是事件，`switch (lparam)` 里只有 `WM_LBUTTONDOWN` / `WM_RBUTTONDOWN` / `WM_MBUTTONDOWN` / `WM_CONTEXTMENU` / 双击，**没有任何 `…UP` case**；而且 Electron **从不调用 `NIM_SETVERSION`**。上一版只发 `WM_LBUTTONUP` → 所有 Electron 托盘（QQ、WorkBuddy、新版微信）全部落进 `DefWindowProc`。Steam 是老式 VGUI，认 UP，所以只有它右键有菜单。
  - 铁证：`PostMessage(0x3b065e, 0x8001, 3, WM_LBUTTONDOWN)` → QQ 窗口 `132914` 从 `IsIconic=true` 变 `false`；把 `WM_LBUTTONDOWN` 换成 `WM_LBUTTONUP` 则前后毫无变化。`WM_RBUTTONDOWN` 会弹出 QQ 的菜单窗口（`0x2d09ca` 由 hidden 变 visible）。
- **改法**：v4 图标只发 `NIN_SELECT` / `WM_CONTEXTMENU`（v4 打包）；v3 与未知版本发 **`DOWN` + `UP`**（v3 打包）。这是 Explorer 和 Wine 的共同行为——播整串鼠标消息，各客户端只认自己那一个，不会双触发。
- **重复图标根因**：Wallpaper Engine 每次换壁纸都**重建 `WPETrayWindow`**（`0x1204b2` → `0x1304b2` → `0x1404b2`），且不给旧句柄发 `NIM_DELETE`。旧记录窗口已销毁（`IsWindow=false`），却仍被画成一个一模一样的图标，点了也没反应。`apply` 的 ADD/MODIFY 分支现在先 `retain(IsWindow(key.window))`，死窗口的记录直接丢——图标数 6 → 5。
- **QQ 黑方块是误判**：用户开了几个未登录 QQ，未登录图标本来就是灰的，不是解码失败。`icon_image` 未改。
- **未验证**：真人点击。`PostMessage` 探针能证明「消息到达且被应用处理」，但部分客户端（Steam VGUI）可能用 `GetKeyState` 判断真实按键，探针模拟不了。
- 探针：`G:/Coding/tmp/qq-press.py`（DOWN/UP 对照）、`qq-id-test.py`（id 2 vs 3）、`tray-diag2.py`（窗口快照）。

### （历史，结论部分作废）23:5x 托盘点击转发第一版
用户真人手测（**explorer 全程没在运行**，`Shell_TrayWnd`/`Progman`/`WorkerW` 全归 winova）：Alt+Tab 能循环切窗口、Win+D 能最小化/恢复、Win+V 没反应、托盘只有 Steam 右键有菜单、**所有左键都没反应**。

- **根因（有文档依据，不是猜）**：`NOTIFYICON_VERSION_4` 的参数布局和直觉相反——**事件在 `lParam`**（`LOWORD` = 事件、`HIWORD` = 图标 id），**`wParam` 是光标坐标**（`GET_X_LPARAM`/`GET_Y_LPARAM`）。原实现（以及本次第一版"修复"）都把事件塞进 `wParam`、坐标塞进 `lParam`，v4 应用读 `LOWORD(lParam)` 得到一串坐标 → 全部忽略。Steam 是纯 v3 客户端，只认 `WM_RBUTTONUP`，所以只有它右键弹菜单——这正是"只有 Steam 好用"的原因。
- **第二根因**：`NIM_SETVERSION` 原代码 `.max(4)` 强制升版；且实测**绝大多数应用在我们接管后不会重发版本号**（9 个图标只有 WPE 的 2 个发了 v4），未知版本只能按"各发各的"处理。
- **第三根因**：菜单栏是 `WS_EX_NOACTIVATE`，点击永远不会让本进程成为前台；应用处理点击后要 `SetForegroundWindow` 自己的窗口，没有前台权就"看起来什么都没发生"（右键菜单是 popup，不需要前台权，所以能弹）。照 ManagedShell 的做法，转发前 `AllowSetForegroundWindow(目标进程 pid)`。
- **改法**（`crates/muelle-shell/src/tray.rs`）：
  1. v4 打包改成 `lParam = event | id<<16`、`wParam = x | y<<16`；
  2. ~~照 Explorer/ManagedShell，**同时发旧消息和 v4 事件**~~（**已作废**：v0/v3 图标必须发 `DOWN` + `UP`，见顶部 00:30 节）；版本未知时旧事件用 v3 打包、v4 事件用 v4 打包，各找各妈；
  3. 转发前 `AllowSetForegroundWindow(owner_pid)`，并记 `fg_grant`；
  4. `NIM_SETVERSION` 只接受 3/4，不再 `.max(4)`；
  5. `parse_at` 增加 `MIN_RECORD = 900`，把同通道的 AppBar 报文（`dwData=0`、40–64 字节）挡掉——它们原来会被当成图标 add，**凭空造出幽灵图标**（实测 `total` 因此虚高）。
- **验证**：单测 59 passed（新增 v4 打包、事件映射、AppBar 拒绝、版本净化四项）；`total=6` 不再虚高。
- **未验证**：真人点击（`PostMessage` 探针拿不到前台权，`fg_grant=false`，只能真人手测）。
- **新发现待修**：QQ 的托盘图标渲染成**黑色方块**（图标解码失败，Chromium 动态生成图标），与点击无关。

### 23:05 路线决策：目标"只有 1"，放弃开始菜单 / Snap / 虚拟桌面（新增 `AGENTS.md`）
用户拍板走"拿掉 explorer、只留 Winova"。本轮**只出文档，没改一行代码**：
- **新增 `AGENTS.md`**（项目契约 / 开源说明）：§2.1 明确放弃 12 项（开始菜单、Snap 面板与边缘吸附、虚拟桌面、Jump List、`ITaskbarList3` 三件套、Aero Peek、原生托盘溢出面板、任务栏右键菜单、Widgets、任务栏自动隐藏、`Win+X`、每屏任务栏）；§2.2 列出"不自研就没有 1"的 9 项（托盘宿主、Alt+Tab、Win 键路由、workarea、`Progman`/`WorkerW`、通知中心、显示桌面热键、剪贴板历史、**智能搜索 `Win+S`**）；§3 写清三个硬事实（explorer 无法保证永不出现、Winlogon 必须有退路、`ITaskbarList3` 是最长的兼容尾巴、通知必须打包身份）。
- **新增 `docs/roadmap-solo-shell.md`**：P0 缺口实测 → P1 托盘 → P2 热键/Alt+Tab → P3 workarea + WPE 兼容层 → P4 通知 → P5 文件关联 → P6 切 shell。每阶段带验收判据与风险。
- **关键依赖（已不是新发现，11-20 就实测过、今天复验一致）**：Wallpaper Engine 挂在 `Progman`→`WorkerW` 上，Winova 已经自建这两个窗口（pid 24928），所以杀掉 explorer 后壁纸照常播放。之前没人把它算进"拿掉 explorer"的成本里，现在只需验长稳。
- **开源参考（已核实许可）**：ManagedShell（Apache-2.0，托盘/Tasks/AppBar 的完整机制，首选借鉴）、Cairo Desktop（Apache-2.0，真做过"设为 shell"，但 .NET 200–400 MB 是反面教材）、Seelen UI（AGPL-3.0，Rust 侧 Alt+Tab 用 `hook_dll` + 键盘钩子）、YASB/Zebar/brimbar（`Shell_TrayWnd` 拦截与 `WM_COPYDATA` 的 `dwData` 0/1/3 语义）、WinToastRelay（`UserNotificationListener` 实证）。
- **下一步**：P0 已做（见下条）。**P1 之前先等用户确认，不要动代码。**

### 23:10 P0 实测完成：explorer 杀掉后到底还剩什么（本次未改代码）
按 `docs/roadmap-solo-shell.md` P0 执行：`taskkill /f /im explorer.exe` → 探针 → `start .` 恢复 → 对照重测。全程未模拟键鼠。
- **活的**：Dock / 菜单栏 / 控制中心 / 网络面板 / 桌面图标层全部正常（可见顶层窗口 26→13）；**Wallpaper Engine 壁纸照常播放**——`Progman`(0,0,1920,1080) 与 `WorkerW` 都归 winova(pid 24928)，**项目早就自建了这层**，P3 的"WPE 黑屏"风险直接降级为"只需长稳验证"。
- **托盘：协议层已经通了（推翻 11-20 的"收不到标准数据"）**。同一块顶栏位置，explorer 在时只有系统图标（⌃/输入法/音量/网络/搜索/控制中心/时钟，**没有第三方图标**，守卫生效不自建 host）；杀掉 explorer 后，Steam / Wallpaper Engine / QQ / 微信×2 全部出现在顶栏 → 说明 `announce()` + 新 wire format（`dwData` 是消息种类 1/2/3，不是动词）让应用真的重发了图标。`Shell_TrayWnd` 归 winova、rect 全 0（纯消息窗）。**仍未验证**：点击/右键转发是否真的能唤起应用菜单（需真人点），以及多显示器与 `NIM_SETVERSION` v4 的兼容。
- **workarea 不回弹**：`SPI_GETWORKAREA` 前后都是 [0,28,1920,997]。
- **`ABM_GETTASKBARPOS` 返回 1 但 rect 全 0** → 无有效任务栏位置，不要拿返回值当"能注册 AppBar"。
- **toast 不渲染**：`ToastNotificationManager` 调用成功、两次立即截图右下角都没有卡片 → 通知中心不能靠系统兜底，P4 优先级提前。
- **`start .` 直接拉起 explorer（PID 25708）**：`HKCR\Folder\shell\open\command` = `C:\WINDOWS\Explorer.exe`。接住只需写 `HKCU\Software\Classes\Folder\shell\open\command` → fileman，**不需要 IFEO**。
- **`ms-settings:` 失败与 explorer 无关**：有 explorer 时同样 `0x80040900`，本机就没这个协议关联。
- **Alt+Tab / Win+E / Win+D / Win+S / Win+V 无法自动判定**：`RegisterHotKey` 在 explorer 在/不在时**都返回 FREE**，判据无效；红线禁止模拟按键 → 只能真人手测，别写"已验证"。
- **资源对比（同一时刻采样）**：explorer 433 MB + SearchHost 134 + StartMenu 150 + ShellExperienceHost 109 ≈ **826 MB**；winova 28.3 MB WS / 161.9 MB private（另有 guard 0.9 MB）。注意不公平项：Winova 还没做开始菜单/搜索/通知，且 GPU 显存不计入 WS。
- 探针留在 `G:/Coding/tmp/p0-probe.py`（`python p0-probe.py <tag>` 输出 json + 截图）、`hotkey-probe.py`（热键占用）、`p0-toast.ps1`。数据 `p0-before/after/restored.json`。
- **用户新增需求**：智能搜索（Spotlight 进化版，`Win+S`）已写进 `AGENTS.md` §2.2-9 与 roadmap P2.5（M1 应用/计算/设置/窗口/动作 → M2 USN 索引 → M3 Windows Search 内容 → M4 剪贴板/别名）。启动台保留，不放弃。

### 22:42 音量卡片压制真正生效 + 无无线网卡显示「Wi-Fi 不可用」（提交 `0776df0`）
- **压制为什么一直漏**：`hud::suppress()` 只在控制中心 press/release/drag_to 设一次性截止（4s/1.2s/1.5s），而 `volume_changed` 的判断是 `suppressed() && appear.value<=0.001` —— 拖动中途停顿超过截止就漏，卡片已在屏上时则既不拦也不收。
- **定案**：控制中心只要开着，`watch_outside()`（55ms 轮询）每 tick 调 `hud::suppress(WATCH_MS*4)` 续期；关闭时再补 1.5s。`volume_changed` 在 suppressed 时无条件不弹，已在屏上的直接 `hide()`。`hud::poke()`（点菜单栏喇叭）先 `SUPPRESS_UNTIL.store(0)` 再显示。
- **验证手法**：不必真改系统音量——`PostMessage(WinovaHud, 0x8000+51)` 就是一次音量事件。实测：控制中心开着连发两次 → HUD 均不出现；关闭等 2.2s → 正常出现。
- **无无线网卡**（本机就是）：网络面板不再省略 Wi-Fi 块，改为开关画成关闭态（opacity 0.45、不推 hit）+ 一行「Wi-Fi 不可用」（新增 `network_wifi_unavailable`，三语）；有网卡但关着仍是「Wi-Fi 已关闭」。控制中心 Wi-Fi 卡片同样显示「Wi-Fi 不可用」且**不可点**（不 push hit）——没网卡还点开空面板是骗人。有网卡时控制中心仍走自己的浮层，没有改成跳网络面板。

### 22:10 网络面板独立 + HUD 总音量滑块定案（提交 `82cfd0b` / `0840316`，已构建、已重启）
- **网络面板**（新文件 `apps/dock/src/network_panel.rs`，窗口类 `WinovaNetwork`）：一块连续玻璃浮层，挂在菜单栏网络图标正下方。顶部标题 + Wi-Fi 开关；一行说清当前靠什么上网（有线 / Wi-Fi 名 / 未连接，图标随类型换）；网络列表（锁=加密，悬停该行变白 + 右侧蓝色「连接」，已保存的直接连、未保存的跳系统 Wi-Fi 页）；底部进系统网络设置。机器没有无线网卡时**整块 Wi-Fi 不出现**（本机就是这个情况：`Get-NetAdapter` 只有网线，wlansvc 没跑）；有网卡但关着则显示开关 +「Wi-Fi 已关闭」。
- 入口拆分：网络图标改用新 `Action::Network`，与滑杆的 `QuickSettings` 分开，两个 chip 不再一起亮；面板自己关掉时 `menubar::note_network_closed()`（WM_APP+32）清 chip。外部打开/探针：`PostMessage(WinovaNetwork, 0x804C, anchor_x, 0)`。
- **三个必踩的坑**：① `DWMWA_USE_HOSTBACKDROPBRUSH` 必须在 `CreateDesktopWindowTarget` **之前**设，否则背衬刷子是黑的 → 面板变成实心灰板；② `SetWindowPos` 不会让没有 `WS_VISIBLE` 的窗口出现，要带 `SWP_SHOWWINDOW`；③ 尺寸用 `primary_monitor().scale`，`GetDpiForWindow` 对刚创建还在 (0,0) 的窗口会报 96 DPI（本机因此小一圈）。
- 预览假列表：`WINOVA_NET_MOCK=1`。
- **HUD 总音量滑块**（`0840316`）：拖动期间**一个端点调用都不做**，只动填充/圆点/数字；指针停 140ms 或抬起时写一次（走 `set_level` 顺带解除静音）。原因是 `SetMasterVolumeLevelScalar` 阻塞 + 会给默认端点所有监听者广播，HUD 自己是监听者 → 每次写入自我投递消息、同线程重入。混音器各行写会话音量、无人监听，所以只有总音量那个滑块卡。
- 待真人手测：面板四态里本机只能验「有线」，Wi-Fi 列表/悬停/连接用 `WINOVA_NET_MOCK=1` 的假数据看过排版；真机拖动音量条手感待确认。

### 21:05 最后一圈「底」= DWM 的圆角描边（提交 `8e99d54`，已构建、已重启）
Mica 关掉、卡片去阴影之后，用户仍说「还是没去掉那个底」。逐像素量测（同一块屏幕，面板关/开各截一张相减）结果：
- **卡片缝隙、面板四周与桌面逐像素一致**（左边缘 8 个采样点 delta 全 0，「行缝」整条 delta ≤1）→ 缝隙里**没有任何底板**；
- 但窗口边界上有一条 **约 6 px、约 13 % 黑**的柔和暗边，贴着**整个窗口矩形**走，四边 + 圆角都有 → 这就是「把 UI 全部框起来」的那圈东西。

原因：`window_frame::apply(hwnd, dark, true)` 里的 `DWMWCP_ROUND`。**Win11 给圆角顶层窗口画的不只是圆角，还有一圈跟随整个窗口矩形的柔和描边/阴影**；窗口是矩形、视觉只铺在卡片上，这圈边就浮在空白处变成「底」。`DWMWA_NCRENDERING_POLICY = DWMNCRP_DISABLED` 对它**无效**（实测设置前后像素完全一样），`DWMWA_SYSTEMBACKDROP_TYPE` 也无关（已经是 1）。

修法：控制中心改成 `window_frame::apply(hwnd, dark, false)`（`DWMWCP_DONOTROUND`）。实测这一项一改，左边缘 8 个采样点全变 255（裸桌面）。**结论：凡是「视觉只铺在内容上、窗口矩形大部分是空白」的窗口，一律不要 ROUND**，否则必然出现一圈矩形边。反过来，HUD / 菜单栏 / Dock 这种内容填满窗口的，ROUND 无害。

临时验证手法（无需改源码）：外部进程 `DwmSetWindowAttribute(hwnd, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, 1)` 立刻能看出差别；配套脚本 `G:/Coding/tmp/cc-shadow.py`、`cc-wash2.py`、`cc-band.py`。

### 20:40 控制中心「透明底」的真正原因（提交 `7f06d30`，已构建、已正常重启）
**那个把 UI 全部框起来的底 = Windows 11 的系统背衬（Mica）。** `DWMWA_SYSTEMBACKDROP_TYPE` 默认是 `DWMSBT_AUTO`，Win11 据此给每个顶层窗口的**整个矩形**铺一层模糊的壁纸。它不属于视觉树，所以：
- 给 visual 加 clip / 圆角 → 裁不掉；
- `SetWindowRgn` 缩窗口区域 → 裁不掉；
- 关掉 `DWMWA_USE_HOSTBACKDROPBRUSH` → 它还在一层；
- 调 tint / 换材质 → 只是在这层雾上面再刷一层。

修法：`Center::new()` 里 `DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, 1 /* DWMSBT_NONE */)`。现在卡片之间的缝隙、面板四周都是**裸桌面**。

第二层灰是十张卡片各自的 `CompositionDropShadow`：8~10 px 的缝隙比阴影扩散还窄，十块影子叠成一片灰。`card()` 里的 host visual + shadow 整段删掉，**卡片现在没有任何投影**。

材质回到 DWM 实时背衬：`Theme::for_config(light, glass)` + `CreateHostBackdropBrush`，与 Dock / 菜单栏同一套 tint。**host backdrop 是按 visual 生效的**（旧记忆里「per-window 一把刷子」是误判：那层雾是 Mica），没挂 backdrop brush 的地方完全透明。`show()` 在 `reload` 之前 `set_host_backdrop(true)`（卡片在 reload 里建 brush），`animate()` 淡出到 `value < 0.04` 时 `set_host_backdrop(false)` 再 `SW_HIDE` —— 否则关闭后窗口会留一块自身大小的磨砂矩形。

抓屏方案（`capture_backdrop` / `frost` / `crop` / `screen::frosted` / `screen::blur` / `Theme::clear` / `gfx::bgra_brush` / `Palette::shadow`）全部删除，净减 257 行。105 tests passed。

**实时性已验证**：打开面板 → 用 `SetWindowPos` 移动背后窗口 → 卡片里的模糊内容跟着变。



### 20:10 控制中心材质定稿 + 八条用户问题（提交 `dd06ef7`，已构建、已正常重启）
用户第四条反馈一次提了 8 个问题，全部落地。**最重要的一条认知纠正**：用户要的不是「去掉模糊」，而是「每张卡片自己高斯模糊，像 Dock 栏，但不要任何统一底板」。`196b432` 那种「放弃磨砂换清晰壁纸」是误读，**不要回退**。

- **材质（新）**：窗口**不挂 host backdrop**（`Theme::clear` 强制 `glass=false`）。`show()` 里用 `muelle_shell::screen::capture` 抓一块面板矩形 → `screen::frosted`（三次盒式模糊，半径 `dpi*26`）存进 `Center::backdrop`；每张卡在 `card()` 里按自己的像素矩形 `crop()` 一片当背景 sprite，上面再叠 `Theme::clear` 的半透明 tint（`glass::tint(tone, 1)`，与 Dock 同一个数）。缝隙里是裸桌面，卡片里是真磨砂。`SetWindowRgn` 已删除（它会把卡片阴影一起裁掉）。
- **「透明底」第三个来源（这次才抓到）**：十张卡片各自的 `CompositionDropShadow`（原来 blur `22*scale`、offset `8*scale`、alpha 52）叠在一起，把卡片间隙填成一片灰雾。现在 `9*scale / 2*scale`、alpha 24（dark 44），并且给窗口加了 `window_frame::without_shadow` —— DWM 的整窗矩形阴影同样是「底」。
- **尺寸**：`zoom.clamp(1.0, 2.0)` 在本机（dpi 1.4375、无亮度、layout 375）恒等于 1.0，`PANEL_SHARE` 其实一直没生效。改成 `clamp(0.80, 2.0)` + `PANEL_SHARE=0.46`，`WIDTH` 322→300（`COLUMN 145 / ROUND 56 / SQUARE_W 67.5`）→ 本机 **397×497（屏高 46%）**。窗口宽高各 +2px，否则最右列会被合成裁掉一条。
- **滑条**：`set_slider` 原来只在构建时夹紧、拖动路径不夹 → 与控制中心/HUD 统一 `clamp(0, span-KNOB_W)`。音量行两端换成同尺寸（14 逻辑）喇叭、左右各留 14、轨道两侧对称，去掉右侧 25px 灰圆底（`Id::Output` 的 hit 仍挂在图标上）。
- **HUD 丝滑**：`set_bar` 原来每帧 `Shapes().Clear()` + 新建 geometry/brush；现在 new() 建一次常驻形状，只改尺寸与偏移。数值文字与 chevron 分别用 `value_shown` / `chevron_shown` 缓存。
- **HUD 不再抢镜**：新增 `hud::suppress(millis)`（`SUPPRESS_UNTIL: AtomicU64`），控制中心 press 4000ms、drag 每帧 1500ms、release 1200ms。
- **选中态统一**：只圆底 `dot_on` 变白 + 图标 accent，卡片和文字都不变。专注模式原来整卡染色 + 文字变蓝，已改。顺带回答用户：底部月亮是**暗色模式**（`app::set_dark`），专注模式月亮是 **Windows 专注助手**（`set_focus`，失败兜底 `ms-settings:quiethours`）。
- **字重**：控制中心所有 `Weight::Semibold` → `Regular`，字号 11.5→11.0。
- **Wi-Fi 面板**：高度改 `sheet_height()`（头 44 + 7 + 行×30 + 7 + 26 + 10），关掉 Wi-Fi 时不再留半屏空白；副标题在 off 时显示「已关闭」，列表里重复的那行删掉。
- 新增 `gfx::bgra_brush`；`muelle-shell::screen` 新增 `blur`/`frosted` + 3 个单测。`cargo test --release -p winova` 105 passed、`-p muelle-shell` 59 passed。
- 截图：`G:/Coding/tmp/f2-main.png`、`f2-wifi.png`；探针 `cc-drive.py`（PostMessage 开关/点击；**注意 Pillow 会让进程变成 DPI aware，先 `SetProcessDPIAware` 再 `GetWindowRect`，否则截图裁剪范围会算小**）。
- **静态快照的代价**（已知、可接受）：磨砂是打开那一刻的桌面，背后窗口之后变了不会更新；面板开着切主题也不重拍。要实时只有 Win2D 的 `GaussianBlurEffect`+`CompositionBackdropBrush`，本项目没引 Win2D。

### 14:20 控制中心正式开工（已实现、已构建、已用正常参数重启）
用户拍板「滚去开工」，v5 设计稿已落成代码，不再只改 HTML：
- 新模块 `apps/dock/src/control_center.rs`（约 2500 行）：独立 `WinovaControlCenter` 窗口，DWM host backdrop + `Theme::card_fill` 与 dock 同一材质；模块各自圆角裁切、无底板；Wi-Fi 浮层从按钮矩形融球生长（圆角 22→46→26 过冲）；亮度走 WMI，不支持整条不创建（本机实测窗口高 378 = 456−78，符合设计）。数据取自 `muelle-shell::radios` / `brightness` / `status::AudioWatch` 与 `media::Watch`，新增 `brightness.rs`、`radios.rs`（WinRT `join()`，不要自己写超时 mpsc）。
- 入口：**菜单栏网络图标或齿轮图标**（`Action::QuickSettings`）→ `control_center::toggle()`；不再是 Windows 自己的快速设置。dock 启动时 `start()`、退出时 `stop()`，主题经 `set_theme()` 消息同步。左上角文字仍只有前台应用名，没有第二个 Winova。
- HUD：`media_changed()` 不再让「当前播放」出现或把卡片撑高（媒体块已进控制中心）；主音量滑条改成控制中心的白填充 + 26×15 胶囊滑块，轨道色也统一。混音器里各 app 的细滑条没动（设计稿没覆盖）。
- 修掉一个自己引入的 bug：`hide()` 忘了把 `appear.target` 设 0，面板点第二次关不掉；现在开关实测 `visible 0→1→0→1`。又在 `hide()` 里 `dismiss_sheet()`、在 `reload()` 里恢复 `modules` 透明度，避免融球中途关窗留下残影。
- 验证：`cargo test --release -p winova` 105 passed，`cargo build --release -p winova` 成功，正常参数重启后 PostMessage 探针截图：`G:/Coding/tmp/cc-open2.png`（主面板）、`cc-wifi-sheet2.png`（Wi-Fi 浮层）、`hud-new.png`（HUD）。**未做真人鼠标手测**：融球过渡帧、Wi-Fi 真连网络、拖动滑条、音量实改、主题切换、点击外部关闭，这些都只能用户手点确认。
- 新烘焙 28 个符号 bin（Iconoir/Tabler，同一权重族），`scripts/bake-symbols.py` 已加入条目；别把 `docs/design/*.html` 当成源码入口。

### 00:23 换号后第一轮修复（提交 `526ba2f`，已构建、已用正常参数重启）
用户两条报障都已修，105 tests passed，release 产物是最新的：
- **dock 右键菜单会压在 dock 上**（用户：「有些 Windows 原生软件，右键菜单显示在 dock 底下」）。真因：`menu::Popup::open` 只按「anchor 下方放不放得下」决定方向，而 dock 传的 anchor 语义是「菜单**底边**」。高菜单放不下会翻上去，**矮菜单**（原生程序往往只有两行）反而向下画、正好盖在 dock 身上 —— 所以只有「有些」软件出问题。现在新增 `menu::Place { Below, Above }`，dock 一律 `Above`（站在 dock 顶边，上面真没空间才翻下），桌面菜单和输入法选择器仍是 `Below`，原生菜单走 `TPM_BOTTOMALIGN`。定位抽成纯函数 `menu::fit_vertical` + 3 个单测。实测面板 `y=[783..999]`、dock 顶 1000（`G:\Coding\tmp\dock-menu-shot.py`，只用 PostMessage）。
- **桌面图标与文字不齐**：`gfx.rs::caption_brush` 的布局盒比字宽多 `4*scale`（防 trimming 切边），但文字用 `Align::Left` 从盒左缘画，居中摆放时整行字左偏 2 px。改成 `text_x = pad + (box_w - inner_w)/2`，六圈阴影环一起右移。实测抓 `WinovaDesktop`：8 个 cell 的文字中心对 cell 中心 **−0.5 ~ +0.5 px**（修复前 −2）。
- 踩坑记录：**`cargo fmt -p winova` 会重排整个 crate**（本仓库 HEAD 并非 fmt 干净，产生 12 文件/354 行无关 diff）。已回滚重放，提交只含 4 文件 126 行。以后别整包 fmt。`desktop_icons.rs:880` 有一个**既有** clippy error，不是本轮引入，未动。

### 交接结论（先看这几条）
- **最后一个代码提交 `dd06ef7`**（控制中心材质定稿 + 八条维修；跑 `git log --oneline -3` 看），`git status` 只有一个未跟踪的 `sample/file-manager.png`（11-25 14:51 出现，来源不明，**未提交、未删除**，等用户指示；多半是他放进来给下一轮看的参考图）。`target/release/winova.exe` 已按最后源码重建，桌面已用**正常参数**（无测试环境变量）重启；`winova-fileman.exe` 本轮没改。当前两个 `winova.exe`（主进程 + `--guard`）在跑，这是正常状态，别按 pid 推断健康度。
- 近期提交链：`5b5bd03` → `526ba2f` → `88ac632`（交接）→ `263f63c`（控制中心）→ `cdd1a71`/`196b432`（底板两轮试错）→ **`dd06ef7`（材质定稿）**。105 + 59 tests passed。
- **未响应第五轮已修复**（证据在 11-24 19:45 节）：`tracker.rs` 把跨进程 `GetWindowTextLengthW` 换成 30ms 超时的 `SendMessageTimeoutW`，hung 窗口跳过且有日志探针；栈证据 + 30 次 ALIVE 探测都通过。换号后仍建议真人复验一次「右键桌面图标 → 菜单打开 → 鼠标停在子菜单行」。下方 15:56 历史节里「先别 kill 5844」**已作废**。
- **本次交接最需要真人手测**：① 控制中心整体大小是否满意、磨砂观感、拖两条滑条、HUD 是否丝滑、Wi-Fi 面板、主题切换、点击面板外关闭；② 多选图标后整组拖动（桌面是点击穿透 + 轮询指针，PostMessage 探针驱动不了）；③ 最小化窗口那一瞬 dock 缩略图是否还错位一帧（我已用高速抓帧 AB 验证，但只覆盖自动抓帧路径）；④ 右键桌面图标 + 悬停（未响应复验）。

### 11-24 深夜完成的四轮（已构建、已提交）
1. `626325d` / `1898d99` / `7361180`：Clash Party 猫图标修复（`fit()` 用 alpha≥128 量墨迹 + 半尺寸重取，缓存魔数 WDI6）；符号库统一到 `apps/dock/src/symbols.rs`（Iconoir/Tabler/Phosphor 烘焙， printer/chevron 都不再用字体字形）；菜单宽度按内容自适应、快捷键字母与标签同基线、箭头与字母合并到 `RIGHT_SLOT` 同槽、选中态方角贴边、`ICON_DROP=1.0`。
2. `0f6768b`：**菜单首/末行高亮贴面板边**（`menu.rs::slab()` 纯函数 + 单测；shape 和 visual 两个 size 同步改）；**桌面文字** 13pt / 行距 1.26，统一 `LABEL_WIDTH/LABEL_TOP/LABEL_LINE`；**多选一起拖**（按已选中图标不再 collapse，只有按下未移动再松开才收成单个；ghost / Auto 整组保序平移 / Free 整组位移 / OLE 拖出同一组索引）；**最小化缩略图错位**（`place_windows()` 调 `SetWindowPos` 后 `thumbnails.invalidate()`，清掉缓存的目标矩形）。
3. `5b5bd03`：桌面标签阴影按用户反馈减淡并去裁剪感。`gfx.rs::caption_brush()`（注意 `label_brush()` 已被 dock 提示气泡占用）把 6 圈淡环 + 白字烘焙进同一张 brush；`LABEL_HALO_PAD=7.5`、布局盒另留 4px；环半径 0/1/2/3/4.2/5.4px、alpha 0.13→0.01。**不要再回退到「加一圈浓环」**，那会把直线切口带回来；若还嫌淡，改字色或加极淡外环。
4. 走过的弯路都记在 `.workbuddy/memory/2026-11-24.md`（23:45 / 23:55 两节）：1px 硬阴影、四向描边、`SetScale` 重采样、`CompositionDropShadow`（带不带 mask 都会印暗板）全都不行，别重试。

### 验证口径
- `cargo test --release -p winova` **105 passed** / 0 failed；`cargo build --release -p winova -p winova-fileman` 成功（exe 被占用报 `os error 5` 时先 `taskkill //F //IM winova.exe` 再 build）。
- 菜单底边：`G:/Coding/tmp/menu-bottom2.py` 悬停最后一行，像素实测高亮延伸到面板底边倒数第 2 行，左右贴边、直角，只剩 DWM 圆角裁切。
- 缩略图：`G:/Coding/tmp/min-fast.py` BitBlt 高速抓帧，修复前 `fast-prefix/pre-sheet.png` 的 149ms 帧整排错位，修复后 `fast/post-sheet.png` 的 10/57/147/302/603/1201ms 六帧一致。
- 桌面字：`G:/Coding/tmp/labels-heavy-vs-soft.png`（左旧右新）、`desktop-labels11.png`（正常态）。
- 控制中心：PostMessage 探针（`bar-click.py` 点菜单栏、向 `WinovaControlCenter` 发 `WM_APP+75` 开关、客户区坐标发 `WM_LBUTTONDOWN/UP`）截图 `G:/Coding/tmp/cc-open2.png`、`cc-wifi-sheet2.png`、`hud-new.png`；开关实测 `visible 0→1→0→1`。没碰真实鼠标。

### 仍需真人确认（按优先级）
- **控制中心全部交互**（融球动画、Wi-Fi 真连与开关、滑条拖动、主题切换、点击外部关闭）—— 探针只证明了消息路径和静态画面，观感与手势必须用户手测。
- 右键图标 + 悬停（未响应第五轮复验）；多选图标整组拖动；最小化瞬间的缩略图。
- 菜单首行高亮贴顶；桌面文字在深色/浅色壁纸下的观感；第三方扩展实际 invoke；输入法选择器、剪贴板文件粘贴；Fileman 全交互（IME 中文 / 拖入拖出）；顶部底色不挡拖动、音量 chip、Launchpad 压 Dock、减弱动画开关。
- 严禁模拟鼠标/键盘（`SetCursorPos`/`SendInput`）；PostMessage 探针只覆盖消息路径，桌面层点击穿透 + `poll_pointer()` 的路径必须真人手测。
- **构建前先看空间**：G 盘 14:52 只剩 **978 MB**（长期接近满）。`cargo build --release` 本次增量耗了约 1–2 分钟并刚好够用；下次如果空间不够，把 `CARGO_TARGET_DIR` 指到 D 盘（约 18 GB 可用），不要删 `target/` 里的东西救急。

### 历史：19:45 这一轮（菜单定稿、桌面排列、drag ghost、半透明）—— 已构建并重启，优先级低于上方 00:17 节

产物：`target/release/winova.exe` 19:38、`winova-fileman.exe` 19:35，两者 PE subsystem=2（GUI，不会再弹终端）。

- **毛玻璃再透一档**：`glass.rs::LAYER_ALPHA` 150 → **128**。dock（1 层）59% → 50%，菜单（2 层）212 → 192。用户要求「dock 透一点」，数值要动就只动这个常量。
- **菜单宽度固定**：`menu.rs::MENU_WIDTH = 252`（逻辑像素），根面板和子面板同一宽度；超长行用 DWrite trimming 出「…」。此前宽度跟最长标签走，右键音频文件和右键 PPT 是两种宽度，用户明确要求统一。
- **字号/字重**：`FONT 13.8 → 13.6` + `LABEL_WEIGHT = Semibold`（`gfx::text_brush_weighted_fitted` 新增）。用户「字有点细，但加粗怕糊」；semibold 是真字重，不是 faux bold。
- **子菜单箭头**：`ARROW_RIGHT = 15`（原来 `width - TEXT_RIGHT + 2`，几乎贴边框），`TEXT_RIGHT 16 → 18`、`SUBMENU_ROOM 12 → 24`。
- **浅色主题**：桌面层的 `dark` 以前只在 `start()` 里给一次，切主题后桌面菜单一直是深色。新增 `desktop::set_theme(dark)` → `WM_THEME (WM_APP+75)`，`app.rs::reload_config` 里调用。
- **桌面图标高亮**：原来是 `rgba(255,255,255,26)` 白色 10%，浅色壁纸下等于不存在（用户切浅色后报「高亮没了」）。现在按 tone：深色 `255,255,255,30` / 浅色 `0,0,0,26`。
- **拖动幽灵图**：`Desktop::build_ghost` 在拖动开始时建一次副本（图标+标签，opacity 0.85），之后只 `SetOffset` 容器；原图标留在原地，松手才落位（macOS 行为）。`ghost_layer` 在 label 与 edit 之间。
- **排列方式 + 自由排列**：`desktop_shell::DesktopState`（`desktop.json` 扩展：`cells` / `free` / `arrange` / `hidden` / `verbs` / `show_icons`）。`Desktop.pos` 成为唯一绘制坐标来源；`Auto` 由 cells 推出，`Free` 用 `free` 里的落点（拖动松手后按像素记）。命中/框选/编辑/键盘顺序全部改走 `pos`。
- **右键菜单自定义**：文件菜单按 key（`MENU_ROWS`）显隐，第三方项按 `verb:` 显隐，「第三方菜单项」可整组关掉；面板是 `MenuItem::Toggle`，**点了不关菜单**（`menu::MENU_TOGGLED = WM_APP+76`）。新装的软件第一次右键即出现在面板里、默认可见（`state.verbs` 记录已见过的 verb）。
- **桌面空白菜单**：去掉「个性化」，改成「图标排列方式 ▸ 自动排列 / 自由排列」+「显示/隐藏桌面图标」+「新建 ▸ 文件夹 / 文本文档」+「自定义右键菜单…」。
- **菜单栏日期**：`text_brush`（13.0 Regular）→ `text_brush_weighted(12.8, Semibold)`。
- **文件管理器弹终端**：`file_manager.rs` 的 `EXE` 还指向老的 Slint 原型（`G:/Coding/slint-fileman/...`，控制台程序），改成同目录 `winova-fileman.exe`，并给 `apps/fileman/src/main.rs` 加 `windows_subsystem = "windows"`。**这一条同时修掉了「打开文件管理器弹出一个终端」**。
- **未定位**：用户报「有些图标特别小（例如 Stellaris）」。已核对：缓存里 Stellaris 是完整 256×256、bbox 满幅；dock 槽位视觉尺寸固定、笔刷默认 Fill 拉伸，理论上不会变小。**下一步需要用户指出是哪一层**（dock 槽 / Fileman 网格 / 桌面图标 / 菜单栏托盘），再对症下药。

### 毛玻璃：四套配方已收成一套（`apps/dock/src/glass.rs`）

用户原话：「这里一个色，那里一个色的……不统一就是很廉价」。不是感觉问题，是代码里真有四份互不相干的色：

| 表面 | 旧值（浅/深） | 判据 |
|---|---|---|
| dock 本体（`scene.rs`） | `245,245,247 @64` / `13,15,18 @56` | `config.dark` |
| 自绘菜单（`menu.rs`） | `246,246,248 @215` / `38,38,40 @175` | 桌面菜单用**系统外观**，dock 菜单用 `config.dark` |
| 菜单栏面板（`menubar.rs`） | `247,249,252 @243` / `7,9,13 @242` | 壁纸明暗 `dark_backdrop` |

用户的机器是 `config.dark=true` + 系统浅色，于是**桌面菜单近黑、桌面菜单（另一处）近白**同时出现。

- **现在只有一个来源**：`glass.rs` 定义 `Tone::Light/Dark`（中性灰 `246,246,248` / `32,34,38`）和单一 `LAYER_ALPHA=150`；表面之间**只允许差层数**——dock/HUD 一层（150，壁纸透出），菜单和带文字的面板两层（212）。这是 macOS 的做法：一套材质家族，菜单比 dock 实，但绝不是第二种灰。
- **判据统一为 `config.dark`**：`Desktop` 新增 `dark` 字段（`desktop::start(..., dark)`），桌面菜单和输入法菜单都不再读 `uses_light_theme()`。改外部 config.json 后重启生效。
- **实测对照**（1920×1080，深色主题）：菜单 `(67,69,74)`、dock `(119,104,87)`，两者都等于 `(32,34,38)` 分别以 83% / 59% 叠在壁纸上——算得出来，不是看着像。
- 数值全部是**单点常量**（`glass.rs` 顶部），用户拍板后改那里；不要在各面板里另写 rgba。

### 菜单图标：只在"值一个图标"的地方加

- **原则**（用户纠正过两次）：不要每行都挂图标（"只会增加别人的阅读时间"），但要给标志性的（如打印），且**加上的图标彼此必须可区分**。
- **打印**：`ICON_PRINT=9` + 字形 `U+E749`，仅对 `file_actions::printable()` 认的类型出现（txt/pdf/图片/Office 等硬编码表，避免右键时读注册表）。
- **第三方扩展项**：从注册表反查每个 verb 的程序（`HKCU\Software\Classes` → `HKCR`，依次试 `SystemFileAssociations\<ext>\shell\<verb>`、`*\shell\<verb>`、`<ext>\shell\<verb>`，读 `Icon`，退化到 command 的 exe），在**worker 线程**用 `icons::load_icon` 取图标存进 `Extension.icon`。实测 Qoder、夸克网盘有图标；`pintohomefile`、`removeproperties`、`kother_to_pdf` 这类没注册 Icon 的保持纯文字——**不要给它们硬造图标**。
- `menu::Icon` 现在是 `Glyph(char) | Image(Arc<IconImage>)`，两者共用同一条图标列（`ICON_LEFT=14`、`ICON_SIDE=16`）。

### ✅ 未响应（第五轮）：已定位并修复 —— 跨进程窗口标题查询把 UI 线程卡死

- **根因（有栈证据，不是猜测）**：`crates/muelle-shell/src/tracker.rs::is_app_window()` 在枚举顶层窗口时对每个窗口调用 `GetWindowTextLengthW(hwnd)`。这个 API 看着像只读查询，实际**向窗口所属线程同步发送 `WM_GETTEXTLENGTH`，且自身没有超时**。只要前台某个应用（当时是 Chrome）的窗口一时不处理消息，整个 shell 的 UI 线程就停在那里。
- **现场栈（16:19，pid 15964，挂死 3 分钟，抓 dump 后分析）**：UI 线程 `tid 3824`，`rip = win32u.dll+0x1384`（`NtUserMessageCall`），栈上 `user32+0x173c6 / +0x17978 / +0x10c1c / +0x15ac0`，Rust 只有一帧 `winova+0x174db1`。反查该返回点的 IAT 槽 `0x39cd98` → **`user32.dll!GetWindowTextLengthW`**，调用者 `winova+0x1742f2`。日志同时显示 `[desk] poll alive fg=Chrome_WidgetWin_1`，前台正是 Chrome。
- **为什么会"右键一下就卡"**：前台窗口一变，`app.rs:3881` 就调 `self.tracker.list()` 重排窗口顺序；枚举途中撞上一个忙窗口即卡死。右键图标恰好改变了前台/焦点，所以看起来像右键触发的。
- **修复**（`tracker.rs`）：
  1. 新增 `TITLE_TIMEOUT_MS = 30`，跨进程标题查询改走 `SendMessageTimeoutW(WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG|SMTO_BLOCK, 30ms)`；同进程窗口仍走直读（不跨线程、零成本）。
  2. 系统已标记为 hung 的窗口（`IsHungAppWindow`）直接当作"有标题"，不花超时。
  3. **超时视为"暂时忙"而不是"无标题"** —— 否则那个 app 的图标会闪一下消失，下次刷新再回来。
  4. 标题检查从 `is_app_window()` 的**第一项挪到最后一项**：先做样式/owner/cloaked 的廉价过滤。实测 256 个顶层窗口只有 2 个真正需要跨进程查询。
  5. `tracker::title()` 同样换成带超时的 `WM_GETTEXT` 路径。
- **验证（不是"应该好了"）**：造了一个真实窗口，正常跑消息循环，但收到 `WM_GETTEXTLENGTH` 时故意延迟 3 秒（等价于真实里那个忙窗口）。旧逻辑会阻塞 3 秒以上，新逻辑日志为 `[track] title len hwnd=0x180042 answered=0 len=0 in 30.8556ms`，`[track] list -> 2 windows of 256 top-level`；期间每 500ms 探测 dock 的 `WinovaWindow`，30 次全 ALIVE、最差 14ms。探针脚本 `G:\Coding\tmp\slow-window2.py`、`G:\Coding\tmp\hang-window.py`、栈分析 `G:\Coding\tmp\thread-stack.py`。
- **诊断开关**：`WINOVA_TRACKER_PROBE=1` 打印每次跨进程标题查询的耗时和 `list -> N windows`。下次再有人说卡，先开这个看有没有 `answered=0` 的行。

### 同一轮的菜单交互修复（18:20 重做，前一版判断错了）

用户实测「点空白仍关不掉 + 菜单开着时 dock 没悬停动画」，两条都还存在。重新查证后，**真正的原因是菜单与 dock 的鼠标捕获互抢**，不是"没拿到前台"：

- 菜单 `Popup::open` 里 `SetCapture(hwnd)`；dock 的悬停 `on_mouse_move → track_leave` 也会 `SetCapture`。菜单开着的第一帧内，dock 的悬停捕获把捕获抢走 → 菜单收到 `WM_CAPTURECHANGED` → `DISMISSED` → **一帧内自己关掉**（日志 `[menu] closed: chose=false open=288ms`）。
- 反过来，菜单持有捕获期间 dock 收不到任何 `WM_MOUSEMOVE`，所以悬停放大停住。
- 前一版的 `menu::covers` + `sample_hover` 之所以没用：`covers` 本身是对的（实测光标在菜单上返回 true、在外面返回 false），但菜单已经被捕获变化关掉了，轮询根本没有机会救它。

**现在的结构（`36e1152`）**：菜单**不再** `SetCapture`，交互全部由桌面 16ms `poll_pointer` 驱动：
- `menu::track(screen)`：命中行就高亮，并按其打开子菜单；
- `menu::press(screen)`：命中行执行该行；命中面板空白保持不变；落在所有面板外就关闭；
- `menu::key(vk)`：Esc / 上 / 下 / 左 / 右 / Enter，同样由轮询采样（菜单拿不到前台，收不到 `WM_KEYDOWN`）；
- 命中测试统一走 `Popup::hit`（`ScreenToClient` + `panel_at`），悬停和点击不可能判到不同的行。
- 窗口过程里原有的鼠标/键盘分支保留，消息真到了也走同一套逻辑。

**顺带的结构改动**：「发送到」由 5 行平铺改成子菜单。

**图标**：用户明确否决（"全部加图标会混乱""只会增加阅读时间"）。已全部撤掉，菜单保持纯文字；`MenuItem` 保留可选 `icon` 字段和绘制列（`TEXT_LEFT_ICON = 42`），但没有一行传 `Some`。要点名哪几项再加。

**自检钩子**：`WINOVA_DESKTOP_MENU=icon WINOVA_MENU_SELFTEST=<行号>` 会直接调用 `menu::selftest_press`，走 命中→执行→投递 全链路，不模拟鼠标。实测 row 6 → `run_menu id=6`（属性），row 8 → 打开"发送到"子菜单。

**误判留档**：曾怀疑 rows/items 索引错位（以为分隔行不算一行），实测 `build_panel` 也给分隔行 push 了 `Row`，两者一一对应，改动已回滚——不要再"修"这个。

### 另一个待观察项（不是本次修复目标）
`WinovaMenuBar` 在整分钟时会阻塞 210–260ms（16:38/16:39/16:40 三次采样都命中）。来源是每分钟一次的时钟重绘（`schedule_next_minute`）。单次 250ms 不会触发看门狗（它连续 4 次 × 5s 才动），但和"点一下菜单栏像卡了一下"的手感可能有关，尚未处理。

### 仍需真人确认（本轮的验证交给了用户）

- 菜单打开后**左键点空白处**能否关闭；**菜单开着时把鼠标移到 dock**，图标放大动画是否回来。
- 重开图标右键菜单、连续右键几次、悬停"发送到"行，确认不再出现等待光标。
- `send_to_targets()`（读 SendTo 目录）仍在 UI 线程同步执行（实测 6–250µs），这次没有证据指向它，先不动。

---

## 📌 历史取证（2026-11-24 15:56，第五轮未定位时的记录，保留备查）

### 🚨 当时：未响应没修好（第五轮，未定位、未修复）

- **用户反馈原话（15:56）**：「我就是随便右键了桌面的一个图标，现在就这样子了。现在这个状态未响应。然后我也没有去主动去选什么发送到传真邮件人，我也没有点击这个按钮，我就是打开这个菜单，然后现在全部都卡死了，dock 也卡死了。」截图：`C:\Users\Administrator\.workbuddy\clipboard-images\clipboard-2026-11-24T07-56-00-867Z-d95ff370.png` —— 图标右键菜单**已经画出来了**，高亮停在「发送到 Fax Recipient」那一行（用户没点）。
- **现场硬判据（15:56 实测，写本文档时进程仍在，未 kill）**：`winova.exe` **pid 5844 `Responding=False`**，StartTime `2026-11-24 15:52:22`；另一 pid 19152 `Responding=True`（launcher stub）。所有 Winova 窗口同属 UI 线程 **tid 12320**，主线程状态 `Wait / UserRequest`：`WinovaMenu` hwnd `0x80124` (22,585,230,978) 仍可见、`WinovaWindow` `0x80322` / `0x80308`、`WinovaDesktop` `0x70662` 全部 `IsHungAppWindow=1`。
- **上一版结论作废**：本文件此前写「四轮未响应全部修复」「5844/19152 `Responding=True`」——后者只是 15:52 刚启动那一刻的快照；4 分钟后同一 pid 就 hung。**前四轮修复只覆盖已测路径，不是全修好。接手者不要把「已修好」当事实。**
- **排除/待查**：用户没有点击任何菜单命令 ⇒ 不是第二轮的 shell 执行路径；菜单已呈现 ⇒ 也不是第三轮的菜单构建等待剪贴板。卡点在**菜单呈现之后的 UI 线程**，候选（均为待验证假设，**不是结论**）：
  1. 图标菜单构建里 `build_selection()` 同步调 `file_actions::send_to_targets()`（读 `%APPDATA%\Microsoft\Windows\SendTo`），截图里三行「发送到 …」就来自这里；
  2. 扩展 worker 完成后 `WM_EXTENSIONS` → `drain_extensions()` 的回送路径（`apps/dock/src/desktop.rs`）；
  3. `apps/dock/src/menu.rs` 的 `WM_MOUSEMOVE` → `set_hot()` → `sync_children()` → `open_child()` / `close_deeper()`，以及焦点处理 `missed_focus` / `take_foreground()`；
  4. 悬停那一行若有子菜单，`open_child()` 会现算文本尺寸并新建面板（`measure()` / D2D 资源）。
- **给下一位接手者的第一动作**：**先别 `taskkill` pid 5844**，保留现场取栈/窗口证据；再看截图定位第几行、用 `PostMessageW` 探针复现（禁止模拟真实鼠标键盘）。此前所有探针都只测「菜单打开后点击」和「空白处右键」，**从没测过图标右键菜单打开 + 鼠标停在上面**这条路径。

- **仓库**：git 干净。最新提交 `8f2c605`（文档；最后一个代码提交是 `bdeaae0`，`git log --oneline -1` 为准），提交身份 `Muelle <muelle@local>` 已在仓库内设好。**交接时「产物落后源码」的警告已解除**：`winova.exe`（15:51:07）/ `winova-fileman.exe`（14:00:02）均新于源码；但当前 `winova.exe` 进程 5844 已 hung（见上）。
- **今天做完的三件大事**：① 底色模型简化成「深色/浅色 + 毛玻璃开关」，去掉渐变纱（见中午节）；② 桌面右键自绘菜单，视觉定稿 + 功能补齐 + 打开提速（见下午节）；③ 前四轮「未响应/转圈」在**已测路径**上定位并修复，**第五轮（图标右键打开菜单即 hung）仍未修**。
- **未响应修复总表**（同一症状，四个不同根因，均只在各自已测路径上验证；**第五轮见上方，未修**）：
  1. 菜单 `show()` 跑模态循环停掉 dock 主循环 → 改 `menu::open()` + 主循环 `route()` + `MENU_CHOICE` 消息回传（`1d7545e`）。
  2. 点「打开」时 `desktop_shell::open` 在 UI 线程同步 `ShellExecuteW`/COM 握手 → 整段挪到自建 STA 工作线程；`desktop_dirs()` 收进真正需要的分支（`88f0e66`）。
  3. **右键桌面就转圈**（用户最后一次反馈）：`background_items()` 同步调 `file_actions::clipboard_files()`，`OpenClipboard` 会等持锁程序 → 改为 `CLIPBOARD_READY: AtomicBool` 缓存，worker 用 `GetClipboardSequenceNumber()` 监测变化才开剪贴板；BG_PASTE 的剪贴板读取 + `IFileOperation` 也挪到自建 STA worker（`bdeaae0`）。
  4. 早期焦点瞬时丢失导致菜单一闪就关 → 连续两次检测才关；`Pointer::settled` 吞掉关菜单那一下抬键防穿透（在 `1d7545e` 里）。
- **验证脚本**（`G:/Coding/tmp/`，全部只用 `PostMessageW`，**不碰真实鼠标/键盘**）：`menu-async-probe.py`（键盘路径）、`menu-mouse-probe.py`（`ROW` 选行、`MODE=icon|background`、`DISMISS=1` 测空白关闭）、`clipboard-holder.py N`（持锁 N 秒压测）。**判活必须查 dock 窗口 `WinovaWindow` 的 `SendMessageTimeout(WM_NULL)`**；查已销毁的 `WinovaMenu` hwnd 会得到假阴性。硬判据：剪贴板被外部持锁时，菜单仍在 6.4ms 内呈现、dock 连续 4 秒 `responds=True`。
- **仍需真人手测（头号：最上面第五轮「图标右键打开菜单就未响应」）**：菜单悬停子菜单、第三方扩展实际 invoke、输入法选择器回传、剪贴板文件粘贴（严禁我模拟输入）。之前写的「鼠标点击已验证」只覆盖探针发消息的 row 0/2/4/6，不等于真人鼠标全路径。
- **遗留可疑点**：`apps/dock/src/file_manager.rs::EXE` 仍指向旧 `G:/Coding/slint-fileman/target/release/fileman.exe`，交付物是 `winova-fileman.exe`；点桌面文件夹实际走哪个需真人确认。`apps/dock/src/desktop.rs.bak` 待删（须逐项点名授权）。

---

## 交接更新 2026-11-24 中午（底色模型简化，提交 `0048e2f` / `234482a`）

用户当轮要求（原话）：「这个毛玻璃感觉有点像加了渐变，不要这样子，我只要一个高斯模糊即可」「现在这里的设计有点乱了，你干脆就只改成深色和浅色切换吧，然后它们再自带一个毛玻璃的开关，其他东西不要了」。

- **渐变来源**：`apps/dock/src/scene.rs` 的 `GlassSurface` 在 tint 之上又叠了一层 `sheen`（白 38 → 0 的纵向线性渐变，`veil()` 缩放）。这就是「毛玻璃像加了渐变」的真凶。**已删除**，`card_fill`/`panel` 同步删掉。边框 rim 的斜向渐变描边**保留**（那是描边不是底色，用户自己的 `dockOutline:false` 本来就不画）。
- **配置模型**：`GlassMode` 四选一（system/dark/light/solid）+ `glassOpacity` 全部退役，换成 `Config::dark: bool` + `Config::glass_blur: bool`。旧文件里的 `"glass":"dark|light|solid"` 由 `Config::legacy_glass`（`#[serde(rename="glass", skip_serializing)]`）在 `sanitized()` 里迁移成新两个字段，**不丢用户的深浅偏好**；`legacy_glass` 只在反序列化时存在，序列化不写回（有测试 `load_should_fold_the_old_backdrop_into_dark_and_blur`）。
- **主题**：`Theme::for_config(light, blur)`，两层参数。`blur` 已经是「用户开关 && `system::transparency_enabled()`」的合成值；`blur=false` 走不透明纯色（深 `#2C2C2E` / 浅 `#E2E2E4`）。色纱常数 `BLUR_TINT_ALPHA_DARK=56` / `BLUR_TINT_ALPHA_LIGHT=64` —— **这两个数就是「通透度」的旋钮**，用户说太闷就往下调（176 → 88 → 64 已调过两轮）。
- **深浅不再跟系统**：`StageKey.light = !config.dark`，不再用 `uses_light_theme()`。系统设置里的浅色模式不再影响 Dock/菜单栏/HUD，这是用户要的「只有深色/浅色切换」。
- **菜单栏/HUD/预览面板**共用同一份 `Theme` 和一个开关：`MenuBar::create(gfx, usage_enabled, dark, blur)`、`MenuBar::set_surface(gfx, dark, blur)`（原 `set_glass`）；`hud_theme_key` / `needs_hud_restart` 从 `(bool,bool,GlassMode,u8)` 收成 `(bool,bool,bool)`。Dock 右键菜单的 `dark` 也改成 `config.dark`。
- **设置面板**：「外观」只剩 底色（深色/浅色两个 ChoiceGrid 选项）+ 毛玻璃 Toggle；浓度滑杆、描边开关、以及只对 system 生效的逻辑全部删除。i18n 三份文件的旧键（glassHint/glassSystem/glassDark/glassLight/glassSolid/glassOpacity*/outline*）删净，新增 surface/surfaceDark/surfaceLight/glassBlur/glassBlurHint。`styles.css` 删掉 `.mode-system`/`.mode-solid` 两个色块。
- **验证**：`cargo test -p muelle-config`（16 通过）、`cargo test -p winova`（hud 重建用例已改）、`tsc --noEmit` 干净；`winova.exe` 与 `winova-settings.exe` 已重建并重启。截图 `G:\Coding	mp\dock-light-glass4.png`（浅）、`dock-dark-glass4.png`（深）、`settings-surface.png`（设置面板）；抓图脚本 `G:\Coding	mp\surface-shot.py`、A/B 脚本 `surface-ab.py`（改 config.json 后重启进程，**external 改 config.json 不会热生效**，要走设置面板的 IPC）。
- `dock_outline` 仍在配置里且现在无条件生效（原 `mode == System` 判定删除），设置面板不再暴露它。

---

## 交接更新 2026-11-24 下午（桌面右键菜单、性能优化、未响应修复）

用户当轮要求（原话摘录）：「把桌面右键菜单给做了」→「先看之前自绘菜单设计稿」→「以后所有右键菜单，文字贴着左边，左对齐」→「想像 MacOS 一样，字稍微大一点点，文字全部贴在左边」→「有点过于大了…菜单的打开响应还是比较慢，优化。然后把你功能补齐给我做好」→「整个dock未响应，修修」。

- **设计真值** = `docs/design/fileman-menu-v2.html`（已展示给用户并确认）。用户明确 Fileman 与桌面右键菜单是同一个东西，视觉共用；但实现仍是两套绘制栈：Fileman 走 `muelle-ui` 的 painter，Dock/桌面走 `apps/dock/src/menu.rs`，不要强行合并。
- **视觉定稿**：无分类小标题、无框中框、选中行通栏薄纱。文字贴左（无图标时左 14，有图标时保持图标列）、Medium 字重。共用 `muelle_ui::theme::Metrics::menu()`（行高 30、分隔 17、最小宽 208、内边距 6）+ `menu_label_size()`；Dock 侧行高 32→30、字号 14.5→13.8（第一版放太大被回调）。快捷键列 60→76，`Ctrl+Shift+N` 不再被裁成省略号（提交 `fa5ea57`）。
- **功能补齐**：属性/打开方式/打印/终端/发送到/压缩包/显示设置/个性化/新建文本文档、剪贴板 `CF_HDROP` 读取；第三方扩展走 `IContextMenu`（`win-context-menu`）在 worker 线程读并缓存，先到则重建菜单补扩展组，不阻塞开菜单。桌面空白处与图标两套行集齐。提交 `d461d21`、`335b235`。
- **打开慢的三个根因**：Fileman 每个标签量文字都建 1×1 surface（新增 `muelle-canvas::Device::measure` / `Text::measure` 无 surface 测量）；桌面开菜单同步查 shell 扩展（改后台 worker 缓存）；每行双画刷（改单画刷）。实测菜单 draw 1.66ms、present 9.69ms。
- **「整个 dock 未响应」根因**：`menu::show` 跑模态循环，菜单一开就停掉 dock 主循环的输入/动画。已改为消息驱动：`menu::open()` 立即返回，`ACTIVE: RefCell<Option<Popup>>` 持有弹窗，dock 的 `message_loop()` 里 `menu::route(&msg)` 喂消息，关闭时 `PostMessageW(owner, MENU_CHOICE, command, kind)` 回传；`Kind::{Desktop,Dock,InputPicker}` 让命令回到正确 handler，`PENDING_MENU` 保存 dock tile 目标。焦点瞬时丢失要连续两次才算关闭；桌面 `Pointer::settled` 吞掉关菜单那一下的抬键，防止穿透选中壁纸（提交 `1d7545e`）。
- **第二轮「又未响应」（同日下午）**：异步化后键盘路径正常，但**点击**「打开」仍会真卡死（进程 `Responding=False`，菜单窗口残留）。精确日志定位：`run_menu id=1` 之后卡在 `desktop_shell::open` → `ShellExecuteW`/`SHGetKnownFolderPath` 的同步 COM/DDE 握手；`desktop_dirs()` 原先对每条命令无条件调用（两次 COM），打开文件夹根本用不到。已把 `desktop_shell::open` 整段挪到自建 STA 工作线程（`CoInitializeEx(COINIT_APARTMENTTHREADED)` / `CoUninitialize`），并把 `desktop_dirs()` 收进真正需要的三个分支。注意 `desktop.rs` 里 `shell` 是 `crate::desktop_shell`，**不是** `muelle_shell::launcher`——查启动路径别看错模块。
- **验证**：`G:/Coding/tmp/menu-async-probe.py` 用 `PostMessageW`（**不碰真实鼠标**）打开图标菜单，连续 6 秒 `IsHungAppWindow=False`，`End+Enter` 回传 command=8、菜单消失、进程存活；日志 `[menu] presented in 9.69ms`。新增 `G:/Coding/tmp/menu-mouse-probe.py` 用 `PostMessageW` 发 WM_MOUSEMOVE/DOWN/UP 走真实点击路径（**不碰真光标**），`ROW` 环境变量选行；判活必须查 **dock 窗口**的 `SendMessageTimeout(WM_NULL)`，查已销毁的 `WinovaMenu` hwnd 会得到假阴性。修后抽查 row 0/2/4/6 均 `dock responds=True` 且进程存活；最终干净进程 16620/10680 StartTime `2026-11-24 14:00:59`，`Responding=True`。干净的 dock 进程 23836/24896，StartTime `2026-11-24 13:45:46`。`winova.exe` 13:43:59 / `winova-fileman.exe` 13:29:39，**均已新于源码**，交接时的「产物落后」警告已解除。
- 真人手测仍需做：菜单点击/悬停子菜单、第三方扩展实际 invoke、输入法选择器回传。

---

## 交接更新 2026-11-24（换账号，当前权威状态）

### 0. 仓库、产物与接手第一坑

- Winova = Rust workspace 实现的 Windows 桌面外壳（Dock / 顶部菜单栏 / Launchpad / 桌面图标 / HUD / 托盘宿主 / WPE 壁纸宿主），主二进制 `apps/dock` → `winova.exe`；文件管理器是独立二进制 `apps/fileman` → `winova-fileman.exe`；共享能力在 `crates/muelle-shell`、`crates/muelle-canvas`、`crates/muelle-ui`。工作目录 `G:\CodeProject\AdvancedUI`。
- **已是 git 仓库**：基线 `15d4349`；最新提交跑 `git log --oneline -1`（11-24 本交接文档已提交）；仓库内已设提交身份 `Muelle <muelle@local>`（不设会报 Author identity unknown）。交接时 `git status` 干净。命令：`git -C G:/CodeProject/AdvancedUI log --oneline -25`。
- **产物落后于源码（接手第一坑；此为换号当时状态，现已重建，见顶部 11-24 下午节）**：`apps/fileman/src/main.rs` mtime 11-23 **22:27**（含搜索/标签/IME/拖入/拖出/缩略图全部改动），但 `target/release/winova-fileman.exe` 停在 **21:00**、`target/release/winova.exe` 停在 **20:21**。交接时有 winova.exe 进程在跑（pid 20964 / 6228）。**任何手测或截图结论都必须先重建，不能用旧 exe 判断最新代码。**
- 重建/启动（Git Bash）：先 `taskkill //F //IM winova.exe` 解 exe 锁（必要时也 kill `winova-fileman.exe`），再 `cargo build --release -p winova -p winova-fileman`，然后 `./target/release/winova.exe` 与 `./target/release/winova-fileman.exe`。

### 1. Fileman 已完成，不要重做

设计真值是旧 Slint 版 `G:/Coding/slint-fileman/ui/app.slint` 与基准图 `shots/m5-closed.png`；现在是逐像素复刻的自家画布实现，源码拆成 `apps/fileman/src/{layout,model,view,main}.rs`，`Layout` 返回**窗口坐标**（卡片内坐标要加 `CONTENT_X=236`），命中与绘制共用同一份 `Layout`。

- 基础语义（早前已完成）：历史前进/后退、面包屑、上一级、刷新、排序、列表/网格、检查器、行内重命名、剪贴板、删除到回收站、新建、方向键/Page/Home/End/Shift 扩选、F2/F5/Delete。文件操作走 `SHFileOperationW`。
- 右键菜单：`MenuState` + `muelle_ui::paint_menu`，配色在 `view::paint_context_menu` 覆盖成深色卡片材质；先选中指针下的行再开菜单，↑↓ 跳分隔符/灰行、回车执行、Esc 关闭。
- 删除确认框：`ConfirmScene`，整窗压暗 28% + 380×128 面板，模态；Esc/点外取消、Enter 确认。
- 搜索：`all`（磁盘全量）+ `entries`（过滤视图）双层，键击只做内存过滤；⌃F 聚焦、回车交还列表、无匹配文案、换目录清空。
- 标签页：`Tab{title,history,position,scroll,selection,sort,ascending,view,query}` + stash/restore；`Layout.tabs` 字段，标签 247+106k 宽 102，+ 号跟随；最后一张关闭 = 关窗。
- IME 行内重命名：`GCS_COMPSTR` 组字串内联下划线、`GCS_RESULTSTR` 提交、`ImmSetCompositionWindow(CFS_POINT)` 钉候选窗；**组字期必须吞掉 WM_CHAR**（那是拼音回显）。
- 拖入：`FolderDrop` 实现 `IDropTarget` + `RegisterDragDrop`；Ctrl 复制、Alt 移动、无修饰键按卷判断（`same_volume` 处理 UNC）；`main()` 开头 `OleInitialize`。
- 拖出：共享模块 `crates/muelle-shell/src/dragdrop.rs`（CF_HDROP + IDropSource + `drag_out`）；超 5px 触发；**必须在消息借用外调用**（OLE 循环泵消息重入本窗口）：`WM_MOUSEMOVE` 只置 `drag_request`，`proc()` 在 `message()` 返回后取走执行，拖完 `reload()`。
- 真实缩略图：`muelle-shell::icons::load_thumbnail` + worker 线程，192px，`SIIGBF_BIGGERSIZEOK|RESIZETOFIT`；`WM_APP_THUMB` 只唤醒、UI 线程排水道；网格前 96 条 + 检查器那条，换目录清缓存。
- 视觉已逐项核对；右键菜单/确认框/搜索/标签/缩略图有截图：`G:/Coding/tmp/fm-ctx2.png`、`fm-confirm2.png`、`fm-search-box.png`、`fm-tabs-crop.png`、`fm-thumbs-grid.png`、`fm-final.png`。**IME 中文、拖入、拖出及全部交互只能真人手测**（红线禁止模拟输入）。
- 提交链：重建 `6a9ddb4` → 菜单/确认框/坐标修正 `44c9a08` → 搜索 `6ee7228` → 标签 `5ad848f` → 缩略图 `4d1afd8` → 拖入 `8e75a4c` → 拖出 `5fba525` → clippy 清零 `ba632e2`/`3fae05d` → 文档 `b0a260c`。Fileman 自身 clippy 已清零。
- 已修重大 bug：`WM_MOUSEMOVE`/`WM_LBUTTONDOWN` 的 `lParam` 本就是客户区坐标，早期又调 `ScreenToClient` 多减一次窗口原点 (120,80)；现在 `App::point()` 只 `/scale`，`to_client()` 只留给唯一用屏幕坐标的 `WM_NCHITTEST`，**新加鼠标消息不要复用 `to_client()`**。

### 2. 渲染栈已统一，不要重新选型

唯一栈 = Direct2D + DirectComposition；Slint 退役、不引入 Skia/布局引擎、D3D12/DXR 只保留已验证的接入通路（`spikes/src/bin/spike_d3d12_dcomp.rs`）。`apps/dock/src/gfx.rs` 1061 → 651 行，只剩「画什么」，设备/画笔缓存/文本格式来自 `muelle-canvas`。验收命令必须保持为空：

```
grep -rln "ID2D1DeviceContext\|CreateSolidColorBrush\|D2D1_" apps/ crates/ | grep -v muelle-canvas
```

性能基线：`spikes/src/bin/spike_list.rs --bench`（GPU，940×620，1000 行）预热后中位 2.05ms / p95 2.90ms / 最差 3.68ms，540 帧无一超 5ms；冷启动最差 14.05ms。D3D 设备硬件优先、WARP 回落。

### 3. 红线（用户偏好，来自用户级记忆 + CLAUDE.md）

- 有中间产物（.blend / 工程源文件）先给源文件，**用户敲板后才接前端**。
- **禁止模拟鼠标/键盘**（`SetCursorPos`/`SendInput`）——交互必须用户手测。
- 视觉改动每步停下给图；出图正文压三五行。
- 用户拍板数值 = 常量（如顶部底色 alpha=84、height=72，Dock height=72），不许顺手优化。
- 用户没提的冲突不存在，别自造限制。
- 破坏性操作（删/移/重命名）需逐项点名授权；「审查清单」≠「授权删除」。删除一律走回收站，且用户会自己清空，删完立刻复核。
- 子代理不传用户 `models.json` 里的自定义模型 id（会走私人额度 → 402）。
- 要清单直接写在回复里，不要生成 `.md` 让他点开判断。

### 4. 环境与排障

- 执行工具是 **bash (Git Bash)**，不是 PowerShell；从 bash 调 `pwsh -File` 被安全策略拒绝。Windows 斜杠开关要 `MSYS_NO_PATHCONV=1`。
- 构建崩溃先怀疑沙箱（无输出 + 非零退出 → 关沙箱重试）。构建失败先看 G 盘空间（长期接近满），再看 exe 是否被运行中的进程锁住（`os error 5`）。
- 诊断脚本在 `G:/Coding/tmp/`：`lp-probe.py`（窗口层级）、`bar-click.py`（DOM 级点击，不碰真鼠标）、`activate-probe.py`（前台焦点）、`fm-shot.py`（`PrintWindow(hwnd,hdc,PW_RENDERFULLCONTENT)` 抓 Fileman，纯 ImageGrab 在窗口被盖住时会抓错窗）。`WINOVA_FILEMAN_STATE` 支持 `grid,inspector,menu,rename,select,ctx,confirm,search,tabs`。
- 设置前端构建：机器没有 pnpm，用 `./node_modules/.bin/tsc --noEmit` + `./node_modules/.bin/vite build`，再 `cargo build --release -p winova-settings`（Tauri 把 `dist` 编进 exe）。

### 5. 还没做 / 待手测（按优先级）

1. **未响应第五轮复验**：右键桌面图标 → 菜单打开 → 悬停子菜单行，确认不再 hung（修复与栈证据见顶部 11-24 19:45 节；下方 15:56 历史节的「未修/先别 kill」已作废）。
2. **多选图标整组拖动**：桌面层 `WS_EX_TRANSPARENT` + `poll_pointer()` 每 16ms 轮询真实指针，`WM_LBUTTON*` 不到窗口，PostMessage 探针驱动不了，必须真人拖一次。
3. **最小化窗口瞬间** dock 缩略图是否还错位一帧（高速抓帧 AB 已过，但真人顺手看一眼）。
4. **重建后手测 Fileman 全交互**：IME 中文重命名、Explorer 拖入/拖出、右键菜单、确认框、搜索、标签、缩略图。
5. 右键菜单自动关闭、菜单首行高亮贴顶、桌面文字深/浅壁纸观感、第三方扩展实际 invoke、输入法选择器、剪贴板文件粘贴：均已改代码，真人手测仍待做。
6. 顶部底色不挡拖动、音量 chip、Launchpad 全屏压住 Dock、减弱动画开关：均已改代码，全部需真人手测。
7. **Dock genie 还原动画**：4 轮未修好，怀疑 UI 线程 `Instant` 与合成器 keyframes 时基不一致；方向是改成合成器动画完成事件驱动。
8. 桌面图标拖出到外部应用（可复用 `muelle-shell::dragdrop`；此前 `SHCreateDataObject` 方案回滚为 `DesktopDataObject`）；图标内联重命名 IME（用户曾叫停，需重新授权）。
9. 硬骨头未验收：托盘宿主在 Explorer 不在时出图标、8 个托盘/HUD 审查问题、USN 增量 Win32 87、WPE 宿主长稳/分辨率/休眠、P3 Winlogon Shell 接管（`--install-shell` + 重启）、杀 Explorer 实测（用户已同意）、内存目标 < Explorer 478MB 私有内存（未测）。
10. 远景：液态玻璃 B 档真折射（关键未知：DComp backdrop/effect group 能否把下层合成像素交给自定义 effect）；Dock/HUD/Launchpad 绘制调用点收进布局 token。
11. 小清理：`apps/dock/src/desktop.rs.bak` 待删——**必须用户逐项点名授权后才能删**。

### 6. 交接文件读法

- `HANDOFF.md`（本文，唯一权威，**git 跟踪**）、`CLAUDE.md`（红线与构建约定）、`HANDOFF-CONTEXT.md`（历史论证，含已推翻结论）、`.workbuddy/memory/MEMORY.md`（项目长期记忆）、`.workbuddy/memory/YYYY-MM-DD.md`（按日排障细节，最新是 `2026-11-25.md`；11-24 深夜的图标/菜单/贴底/多选拖/缩略图/光晕细节在 `2026-11-24.md` 的 23:45 与 23:55 两节）。
- **`.workbuddy/` 被 `.gitignore` 忽略**：换账号（同一台机器、同一个 `G:\CodeProject\AdvancedUI`）读得到；若要换机器/重新 clone，必须手动复制整个 `.workbuddy/memory/` 目录，否则只剩本文。
- 用户换账号后云端对话不互通；**不要试图从历史聊天找上下文**，以上文件 + 源码 + `git log` 就是全部上下文。

---

## 交接更新 2026-11-23 晚（渲染栈统一，最高优先级）

> 用户在当日下午拍板：**不在乎保留 Slint 还是 Direct2D，统一为一个「高性能、低占用、现代化」的栈**。此后不再讨论选型，只做实现。任何后来的模型不要重新论证 SLint/Skia/DX12，结论已经落在代码里。

### 0. 2026-11-23 深夜追加：Fileman 已按设计稿重建（视觉已比对，交互待手测）

**用户当轮的要求原话**：「fileman 跟原来的完全不一样了，我希望你把 UI 做得跟以前的一模一样。」旧的 Slint 文件管理器（`G:/Coding/slint-fileman`，UI 在 `ui/app.slint`，基准截图 `shots/m5-closed.png`）是唯一设计真值，不是重新设计，是**复刻**。

- **文件结构**：`apps/fileman/src/` 拆成 `layout.rs`（全部坐标常量 + `Layout` 的矩形计算）、`model.rs`（读目录、排序、`format_size`/`format_time`/`type_label`、侧栏行、面包屑）、`view.rs`（纯绘制 + `Hover`/`Scene`）、`main.rs`（窗口、输入、文件操作）。**没有一个坐标写死在绘制函数里**，命中和绘制共用同一个 `Layout`。
- **坐标系只有一套**：设计稿里卡片内的控件是「卡片相对」，本实现 `Layout` 全部加回 `CONTENT_X=236` 返回**窗口坐标**。之前把卡片相对坐标当窗口坐标用，导致导航栏整排被裁掉——这是最容易再犯的错，改坐标前先确认返回的是窗口坐标。
- **实测一致的几何**（截图逐项比对过 `G:/Coding/tmp/fileman-final2.png`）：标题栏 40、侧栏 235（行 x11 宽 214，首页行顶 49）、卡片 236/40 圆角 12、导航行 48（按钮 11+30k、面包屑 145、搜索框 `w-195` 宽 135）、工具栏 42（新建 13、分隔 86、工具 96+30k、计数 `w-296`）、列头 90（名称 9、日期 `w-363`、类型 `w-231`、大小 `w-106`）、列表 121、行高 40（图标 8/5 30px、名称 49）、网格 116/6 列 156 高、状态栏最后 30、新建菜单 `content-x+13, y170`。
- **图标不再依赖字体**：`crates/muelle-canvas/src/svg.rs` 解析设计稿的 SVG path（M/L/H/V/C/S/Q/T/A/Z、相对命令、弧线转三次贝塞尔），`crates/muelle-ui/src/icons.rs` 里 31 个界面图标 + 10 类文件图标全部是设计稿原路径。Segoe Fluent 的版本差异不再影响观感。
- **无边框窗口**：`WM_NCCALCSIZE` 把客户区还给整窗、`WM_NCHITTEST` 自绘 6px 缩放边 + 标题栏 `HTCAPTION`、`WM_GETMINMAXINFO` 用工作区（否则最大化盖住任务栏）、DWM 圆角、acrylic 玻璃。
  - **踩过的坑**：第一帧 `WM_NCCALCSIZE` 到达时 `GWLP_USERDATA` 还没装上 `App`，处理不了 → 系统标题栏留在窗口上（客户区 1384×821 而不是 1400×860）。修法是装好指针后 `SetWindowPos(..., SWP_FRAMECHANGED, ...)` 重算一次。**删除这行会让系统标题栏回来。**
  - **玻璃**：Win11 不再按 accent policy 的颜色给 acrylic 上色，只靠它会让外框在亮壁纸下发白。现在由我们自己在 surface 上铺 `#0A0B0E` @ alpha 0.93，blur 只透一点点——外框深浅因此可控，不再随壁纸漂移。
- **已实现的语义**：历史前进/后退、面包屑跳转、上一级、刷新、排序（点列头/排序按钮，文件夹优先）、列表/网格切换、检查器面板（缩略块、名称、类型·大小、修改日期/类型/大小/位置、打开/打开位置）、行内重命名（Backspace/Delete/方向键/Home/End/Enter/Esc，**IME 未接**）、剪贴板（Ctrl+C/X/V）、删除到回收站、新建文件夹/文本文档、双击进入/交给 shell、方向键与 Page/Home/End（Shift 扩选）、Ctrl+A、F2/F5/Delete。
- **文件操作走 `SHFileOperationW`**（`FO_COPY`/`FO_MOVE`/`FO_DELETE` + `FOF_ALLOWUNDO`）：回收站、撤销、长耗时复制都交给 shell，不要自己写循环。
- **右键菜单**（`MenuState` + `muelle_ui::paint_menu`）：在内容区右键打开，先选中指针下的行（不在选区里才换选），再在指针处开菜单，超出窗口边缘会夹回来；行内高亮跟随指针，↑↓ 跳过分隔符和灰行、回车执行、Esc 关闭；「更多」工具按钮在按钮下方开同一个菜单。
  - **菜单配色不能直接用 `paint_menu` 的原色**：那套 accent 蓝是给桌面菜单栏用的，放进这张深色卡片里会成为整窗唯一的彩色。`view::paint_context_menu` 把 palette 的 `surface_translucent`/`accent`/`accent_text`/`border` 重新指向本窗自己的材质（#16 18 1D 面板、白 8% 选中片、白 22 描边），排布仍然完全交给 `paint_menu`，没有第二套菜单绘制代码。
- **删除确认框**（`ConfirmScene` + `layout::confirm_panel/cancel/delete`）：整窗压暗 28%，中间 380×128 面板（#16 18 1D + 白 22 描边、圆角 12），标题「删除」+「将所选项目移到回收站？」，右侧「取消」（白 6% 填充）+「移到回收站」（#D64545）。删除键、工具栏删除、菜单删除都先弹它；Esc / 点面板外取消，Enter 确认；打开期间键盘被对话框吃掉（模态），不会漏到列表上。
- **坐标只转一次（已修的重大 bug）**：`WM_MOUSEMOVE`/`WM_LBUTTONDOWN` 的 `lParam` **已经是客户区坐标**，早期代码又对它调了一次 `ScreenToClient`，等于把窗口原点（120,80）再减一遍——表现就是「点到的位置和鼠标位置不一样」，整体偏左上 120/80 像素。现在 `App::point()` 只做 `lParam / scale`；`App::to_client()` 专给 `WM_NCHITTEST`（它是唯一用屏幕坐标的消息）用，并同样除以 scale。**以后加鼠标消息时不要复用 `to_client`。**
- **搜索**（`query`/`searching`/`narrowed()`）：点框或 ⌃F 聚焦，逐键过滤当前文件夹（大小写不敏感子串），Backspace/Esc 清空，回车把键盘交还列表；无匹配时显示「没有匹配的项目」；切换文件夹自动清空。实现是 `all`（磁盘全量）+ `entries`（过滤视图）双层，键击只做内存过滤不回磁盘。
- **标签页**（`Tab` + `tabs`/`active`）：+ 号开新页（落在当前文件夹）、点标签切换、× 关闭（最后一个关闭窗口）；每个标签独立记忆 history/滚动/选中/排序/视图/搜索词；切换用 stash/restore 换入换出，窗口上始终只有一份 live 状态。标签宽 102、间距 4（247+106k），+ 号跟随最后一个标签；首个标签沿用设计稿的「文件」字样，导航后改用文件夹名。**注意 `Layout` 新增了 `tabs: usize` 字段**。
- **行内重命名 IME**：`WM_IME_COMPOSITION` 读 `GCS_COMPSTR`（组字串内联下划线显示）与 `GCS_RESULTSTR`（提交插入光标处）；`ImmSetCompositionWindow(CFS_POINT)` 把候选窗钉到光标；**组字期间的 WM_CHAR 是拼音回显，必须吞掉**（否则出现「jginhao 你好」，桌面图标重命名当年的坑）。`Renaming` 加了 `composition`/`composing` 字段。
- **拖入**（`FolderDrop` + `RegisterDragDrop`）：`CF_HDROP` 落到当前文件夹；Ctrl 强制复制、Alt 强制移动、无修饰键按卷决定（`same_volume`，UNC 按 \server\share）。窗口创建时注册，`main()` 开头要 `OleInitialize`。
- **拖出**（`muelle-shell::dragdrop::drag_out`，新增共享模块）：按下行后移动超 5px 触发 `DoDragDrop`；只带 `CF_HDROP`（带文本会让部分目标走「稍后粘贴」分支）；**调用必须在消息借用之外**——OLE 循环会泵消息重入本窗口，所以 `WM_MOUSEMOVE` 只置 `drag_request`，`proc()` 在 `message()` 返回后取走执行。拖完 `reload()`。
- **真实缩略图**（`muelle-shell::icons::load_thumbnail` + 后台 worker）：网格大图标与检查器缩略块对 Image/Video 显示 shell 提取的真图（192px，`IShellItemImageFactory::GetImage(SIIGBF_BIGGERSIZEOK|RESIZETOFIT)`），圆角遮罩内等比缩放；提取在 worker 线程，`WM_APP_THUMB` 只做唤醒，UI 线程只排水道。`App::request_thumbs` 每次列表变化请求前 96 条 + 检查器里的那条；换文件夹清缓存。
- **验证状态**：视觉已与设计稿逐项比对（几何、色值、行距全部一致）；右键菜单、确认框、搜索、标签页、缩略图已截图核对（`G:/Coding/tmp/fm-ctx2.png`、`fm-confirm2.png`、`fm-search-box.png`、`fm-tabs-crop.png`、`fm-thumbs-grid.png`）。**IME 重命名、拖入、拖出只能真人手测**（红线禁止模拟输入）。
- **截图核对的办法**（不碰真鼠标）：`G:/Coding/tmp/fm-shot.py` 用 `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT)` 抓 DComp 窗口（纯 `ImageGrab` 会抓到被别人盖住时前景的别的窗口）；`WINOVA_FILEMAN_STATE` 现在支持 `grid,inspector,menu,rename,select,ctx,confirm`（`ctx` 在 (520,210) 开右键菜单，`confirm` 弹确认框，`select` 选中第一行）。
- 本轮已提交：重建 `6a9ddb4` → 菜单/确认框/坐标修正 `44c9a08` → 搜索 `6ee7228` → 标签页 `5ad848f` → 缩略图（缩略图部分）→ 拖入 `8e75a4c` → 拖出 `5fba525`。fileman 自身 clippy 已清零。

### 1. 已经定的事（不要推翻）

- **唯一栈 = Direct2D + DirectComposition**。理由不是「Direct 更快」，而是 DComp 的契约里一个 visual 的 content 只是一张 `ICompositionSurface`，谁生产的它不关心；以后做液态玻璃（折射/色散）或光追 UI，是替换某个 visual 的 content 生产者，不是换栈。接入通路已由 `spikes/src/bin/spike_d3d12_dcomp.rs` 验证（D3D12 swapchain 挂 DComp visual 可行）。
- **Slint 退役**。它没有 Direct2D 后端（只有 femtovg/skia/software），保留它等于保留两套字体、两套动画曲线、两套 DPI 逻辑，正好是用户要消灭的「不统一」。
- **不引入 Skia**（Windows 上只能 softbuffer 或 wgpu，实测 wgpu 后 264MB / 菜单 3.6ms，已回滚）。
- **不引入布局引擎（taffy 等）**。外壳的界面是固定结构的表面（Dock/菜单栏/HUD/菜单/列表），不是任意布局的网页；引入它只加二进制和抽象，不加能力。
- **D3D12 / DXR 不作为主路径**，只保留上面那条已验证的接入通路。
- 液态玻璃的真实边界：Windows **没有**「把窗口背后像素作为纹理交给应用」的官方 API（这正是只有 Mica/Acrylic 而苹果有 liquid glass 的原因）。Winova 是 shell、壁纸与桌面是自己的，所以**壁纸之上**能做真折射；浮在任意第三方窗口之上做不到。不要假装能做到。

### 2. 新增的两个 crate

- **`crates/muelle-canvas`**（绘制层）
  - `Device`：一个 D3D11 设备（**硬件优先，WARP 回落**，回落时启动会打印 `WARP (rasterizado por software)`）。之前是硬编码 WARP，即每帧 D2D 都在 CPU 上光栅化——这是「高 CPU」的真正原因，已修。
  - `D2d`：矩形/圆角/椭圆/描边/线/渐隐线/线性渐变/裁剪/文本/测量/位图。
  - `Canvas`：**复用一张 surface 反复绘制**。`paint_surface` 每次新建 surface 是对的（菜单、图标格这类会变尺寸的内容），错的是拿它做每帧重绘：滚动是一秒六十次同尺寸重绘。
  - `Text`：设备级缓存 DirectWrite 的 format 与 **layout**。滚动时行内容不变、只有位置变，而位置不进 layout，所以命中率接近满。这是把滚动帧从 4.26ms 压到 2.05ms 的那一步。
  - 纯色画笔按颜色缓存，生命周期 = 一次 BeginDraw（画笔属于渲染目标，不能跨帧）。
  - `Color/Rect/Radius/Gradient/Paint/TextStyle` 是与后端无关的描述。
- **`crates/muelle-ui`**（视觉语言与部件模型）
  - `Theme/Palette/Metrics/TypeScale`：颜色与距离收成有名字的角色。`Metrics` 的数字（24 行高 / 11 分隔 / 24 文字列 / 5 选中内缩 / 180 菜单宽）**取自桌面菜单线上在跑的值**，迁移不许改观感。
  - `menu` + `menu_paint`：菜单数据模型、纯计算布局、键盘选择，26 个单测。
  - `list` + `list_paint`：`Scroll`（惯性、边界、可见行窗口、reveal）、`Selection`（单选/切换/范围/键盘）、`Grid`（列数与命中）、行内排版与列头。
  - `scrollbar`：几何、命中（滑块 vs 轨道）、拖动保持抓取点、轨道点击翻页。

### 3. 新的 app 与实测数字

- **`apps/fileman`**（`winova-fileman`）：用自家画布读真实文件夹。文件夹优先排序、系统图标按扩展名缓存、滚动条可拖、双击进目录/交给 shell 打开、Backspace 上一级、方向键/Page/Home/End（shift 扩选）、帧只在需要时画。**这是替代 Slint 文件管理器的第一个真实表面**。（此句写于早期，当时功能远未齐；现已全部补齐，见顶部 11-24 §1。）
- **`spikes/src/bin/spike_list.rs`**（止损测试）：940×620 窗口铺 1000 行，GPU 后端。预热后 **中位 2.05 ms / p95 2.90 ms / 最差 3.68 ms，540 帧无一超 5 ms**；冷启动（字体加载 + 缓存从空填）最差 14.05 ms。跑 `--bench` 复现。

### 4. 仓库与回退

- **本目录已是 git 仓库**（此前不是）。`git log` 从 `15d4349`（统一改造前的完整基线）开始，之后每一步一个提交，任何一步都能回退。
- `vendor/FileExplorer` 是独立仓库，只以引用形式进基线，内容不在这些提交里；它自己那份 `.git` 仍在，可单独回退。

### 5. 还没做（按依赖顺序）

1. ~~`apps/dock/src/gfx.rs` 是并行的一套 D2D 封装~~ **已完成（2026-11-23 深夜，提交 `e9896b9`）**：`gfx.rs` 1061 → 651 行，现在只描述「画什么」（图标、遮罩、岛形、用量环、标签、符号、电池），设备/上下文/画笔缓存/文本格式全部来自 `muelle-canvas`。验收口径：`grep -rln "ID2D1DeviceContext\|CreateSolidColorBrush\|D2D1_" apps/ crates/ | grep -v muelle-canvas` **必须为空**——现在就是空的，加新代码时不要破坏这条。为这次收敛给 canvas 补的原语（运行期 `Path`/`Builder`、几何遮罩图层 `push_mask`/`pop_mask`、`Blend::Copy`、`stroke_ellipse`、位图插值质量、`Color↔windows::UI::Color`）就是以后做玻璃/效果层要用的那几样，别再在 app 里写 raw D2D。
   **仍待做**：Dock/HUD/Launchpad/菜单栏的**绘制调用点**还在各自模块里手写坐标（见第 4 条），那属于「把布局也收进 token」，比 gfx 收敛更慢，不要混在一起做。
2. 桌面右键菜单早已是自绘（`menu.rs` 的 `Popup`/`build_panel`/`add_sprite`，每个元素一个 sprite、hover 只挪一个 sprite），**没有换渲染**，只把度量搬进了 token。原因：换成「整张面板画一张 surface」在 hover 时会退化成每次重绘整块，与「快速响应」相反。
3. ~~Fileman 已补齐：重命名（无 IME）……**仍缺**：IME 重命名、拖放、标签页、搜索执行、右键菜单接入、真实缩略图。~~ **已过期**：以上六项在 11-23 深夜全部完成，见顶部 11-24 §1 与提交链 `6ee7228`→`5fba525`。视觉已按设计稿复刻（见上一节 §0）。
4. Dock/HUD/Launchpad/菜单栏 尚未改用 `muelle-canvas` 的 API（它们共用同一个 `Device`，但绘制仍走 `gfx.rs`）。
5. 液态玻璃 B 档（真折射）未验证：关键未知是「DComp 的 backdrop / effect group 能否把下层合成像素交给自定义 effect」。

---



### 0. 14:30 追加：全局「减弱动画效果」开关（已编译，未验收）

- **配置项**：`crates/muelle-config` 新增 `reduce_motion: bool`（JSON `reduceMotion`，默认 `false`，`#[serde(default)]` 兼容旧配置）。
- **全局闸门**：`crates/muelle-shell/src/system.rs` 新增 `set_reduce_motion()` / `reduce_motion()` / `motion_enabled()`。`motion_enabled() = !reduce_motion() && animations_enabled()`，即用户 Windows 动画设置与本单位开关**同时**允许才播动画。启动（`app.rs` 的 `load_config()` 之后）与设置保存（`reload_config()`）都会同步该全局。
- **受控的过渡**：`muelle-core::spring::Spring::snap()`（新增，直接到位、清零速度）→ dock 的 `amount`（放大）、`slide`（自动隐藏）、`SlotAnim`（槽位增删）、Launchpad 与 HUD 的 `appear` 全部在减弱时 `snap()`；三处 genie 判定从 `animations_enabled()` 改为 `motion_enabled()`；`multi_window_view` 的 `animated` 同上。
- **设置界面**：`apps/settings` 新增「动画」分组 +「减弱动画效果」开关（`App.tsx`、`config.ts`、`i18n/{zh,en,es}.json`）。构建方式：`./node_modules/.bin/tsc --noEmit` + `./node_modules/.bin/vite build`（**机器上没有 pnpm**），再 `cargo build --release -p winova-settings`（Tauri 把 `dist` 编译进去，只改前端不重编 exe 不生效）。
- **未验收**：开关效果只能用真鼠标触发（悬停放大、最小化、启动台），按红线禁止脚本模拟输入，需用户手测。

> 本段由没有聊天记录的接手者也必须能独立理解。它覆盖下方旧版摘要中的运行状态、顶部菜单栏规格、文件管理器状态和“下一步”。旧历史仍可用于理解背景，但凡与本段冲突，一律以本段为准。

### 1. 本轮（11-23）已实际修代码并构建——不再是“只记录”

上一版交接写“用户只授权记录、不开工”。**该授权已被用户后续消息取代**：用户逐项拍板后明确授权修复、清理磁盘、杀 Explorer 实测。本轮已改动 7 个源码文件并构建出 Release 产物。但**用户尚未亲自验收**，禁止把“构建通过 / 截图看着对”写成验收完成。

### 2. 顶部底色 bug：根因与修复（已落代码，待用户手测）

- **根因（已定位，非猜测）**：所谓“底色”不是独立层，是菜单栏 HWND 自己 DComp 树里的一个渐变 SpriteVisual（高 `TOP_SCRIM_HEIGHT=72px`）。菜单栏 HWND 全屏宽、`HWND_TOPMOST`、高约 100px。`HTTRANSPARENT` 只在**同线程**窗口间穿透，跨进程时屏幕顶部 28–72px 这条死带上的鼠标按下到不了应用窗口 → 标题栏拖不动、按钮点不着，同时 72px 渐变盖在窗口上。
- **用户要求的结果**：底色必须在普通应用窗口**后面**；底色不能截获拖动；栏内文字图标仍可点；栏保持 topmost，普通窗口不盖到栏上（用户已确认 macOS 同款）。
- **修复结构**：
  - `apps/dock/src/top_scrim.rs`（新增）：独立顶条窗口 `WinovaTopScrim`，`WS_EX_LAYERED|WS_EX_TRANSPARENT|WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW`，GDI `UpdateLayeredWindow` 画垂直 premultiplied alpha 渐变；**非 topmost**，`place_below()` 插到壁纸宿主之上 → 位于所有普通应用窗口之下。参考 `desktop.rs:250-255` 的既有结论：没有 LAYERED 时 TRANSPARENT 对别的进程无效，所以这里两个 flag 都要。
  - `apps/dock/src/menubar.rs`：菜单栏 HWND 从 ~100px 缩回 **28px 栏高 + 面板高度**（`visual_height` 去掉 `scrim_height`）；底色绘制从 DComp 树移除；`WM_NCHITTEST` 的死带随之消失。
  - `crates/muelle-shell/src/system.rs`：`top_backdrop_is_dark()` 加采样合理性校验 + 保持上次判定（`LAST_LUMINANCE: AtomicU32`），防止底色搬家后 y=2 采样读到应用窗口像素导致黑/白判定乱飘。**alpha=84 / height=72 是用户拍板常量，不许改。**
  - `apps/dock/src/app.rs`：接底色层的桌面窗口句柄查询 / `place()` 联动；底色随栏显示隐藏。
- **不要回退的方向**：不要靠调 alpha、`WS_EX_TRANSPARENT`、`HTTRANSPARENT` 单独“修”；那是层级问题，不是外观问题。也别把底色画回菜单栏 HWND。

### 3. 本轮其它已改功能（均已编译进产物，用户未验收）

| 项目 | 改动 | 证据 / 边界 |
|---|---|---|
| 导航栏按钮选中态 | `apps/dock/src/menubar.rs`：`self.selected` + `add_rounded_box`，点击按钮出现圆角矩形 chip（Tray/Overflow 排除），溢出按钮另有 chip。 | 截图 `G:/Coding/tmp/chip3.png`、`chip4.png`：音量按钮圆角高亮出现、再点可切换。用户本轮要求新做。 |
| Launchpad 压住 Dock | 用户纠正：是 **Dock 压住 Launchpad**，Launchpad 应全屏、图层在 Dock 之上。`apps/dock/src/launchpad.rs` 打开时 `HWND_TOPMOST` + 全屏；`apps/dock/src/app.rs` 的 `place()` 配合。 | 截图 `G:/Coding/tmp/lp-after.png`：Launchpad 全屏且 Dock 被盖住。菜单栏仍可见（macOS 同款）。 |
| 右键菜单自动关闭 | 用户反馈“右键打开后菜单自动关闭”。根因诊断：菜单拿不到前台 → 300ms 焦点定时器把它关掉。`apps/dock/src/menu.rs` 新增 `take_foreground()`（`BringWindowToTop` + `AttachThreadInput` + `SetFocus` + `SwitchToThisWindow`），改 `WM_ACTIVATE`、`FOCUS_TIMER`、`close()` 恢复前台。诊断探针 `G:/Coding/tmp/activate-probe.py`。 | **代码已改并编译，但未启动实测**——这是接手第一件要验的事。 |
| 顶部底色渐变 | 只在壁纸区出现，不盖文件管理器窗口。截图 `G:/Coding/tmp/after-scrim.png`、`top-crop.png`；窗口列 x=700 顶部亮度采样无底色覆盖。 | 代码层已验；拖动/点击必须用户手测（红线：禁止模拟鼠标）。 |

### 4. 用户本轮明确修正的旧账（下方历史章节若冲突，以本节为准）

- **音量点外面关闭：已做好**（旧 §D 说没做，过时）。
- **桌面右键自绘玻璃菜单：已做**，但右键打开后会自动关闭（本轮在修，见 §3）。
- **Fileman 入口：没问题了**（旧账“路径硬编码”不用再管）。
- **文件管理器已定案**：高性能 Fileman，**不要再做选型**（旧 §5.13 是历史，作废）。
- **P3**：用户不懂该词含义，但说每次开机默认就是 winova，已设为开机自启。
- **杀 Explorer 实测**：用户已同意。
- 老账仍未修：Dock genie 还原动画（4 轮没修好，怀疑 UI 线程 `Instant` 与合成器 keyframes 时基不一致，改合成器动画完成事件驱动）；桌面图标拖出到外部应用（先回滚 `SHCreateDataObject` 为 `DesktopDataObject`）；图标内联重命名 IME（用户已叫停）。

### 5. 当前实机状态与接手第一步（2026-11-23 交接时点）

- 磁盘：G 盘剩 **1.6G / 954G**。已清 `target/debug/incremental`（约 625M）。`target/release/winova.exe` mtime **11-23 12:54**（当时是最新产物；**现已过期**，交接时 20:21，且晚于它的源码改动尚未重建，见 11-24 §0）。
- **无 `winova.exe` 进程在跑**（`taskkill` 后后台启动任务连续 exit 1，未成功重启）。产物存在 ≠ 正在运行。
- **本目录已是 git 仓库**（`15d4349` 为统一改造前基线，之后一步一个提交）；改源码前先 `git status` 看有无未提交改动。
- 接手第一步：① `./target/release/winova.exe` 启动；② 让用户手测顶部拖动/点击、音量 chip、Launchpad 层级、右键菜单是否还自动关闭；③ 若右键菜单仍自动关闭，继续看 `menu.rs` 的 `take_foreground()` 与 `FOCUS_TIMER`；④ 本轮尚未同步下方历史章节里的“底色在菜单栏自绘 / 文件管理器选型 / Launchpad 未修”，遇到冲突一律以本段为准。
- 禁止模拟鼠标键盘（`SetCursorPos`/`SendInput`）；交互验证只给截图，由用户手测。子代理不要传用户 `models.json` 里的自定义模型 id（会走私人额度导致 402）。

---

## 交接更新 2026-11-22（最新状态，优先于下方历史章节）

这一节是**整个项目当前状态的唯一权威摘要**。下面的 §0–§14 是 11-19 的历史基线，作为背景保留；与本节冲突时**以本节为准**。

### A. 项目一句话与仓库现实

Winova = 一个常驻 Rust 进程替换 Windows 任务栏/开始菜单的外壳（Dock、顶部菜单栏、Launchpad、音量/媒体 HUD、托盘宿主、桌面图标层）+ P3 登录 Shell 接管。底座 fork 自 Muelle 0.1.9（MIT），本体 AGPL-3.0-or-later。~~**仓库不是 git 仓库**，没有提交历史~~ **已过期**：这里现已是 git 仓库（基线 `15d4349`），用 `git log` 追溯；原文的历史背景仅作参考，见 11-24 §0。

### B. 当前实机状态（硬判据）

- `cargo test -p winova`：**96 passed / 7 ignored**（11-22 20:0x）。
- release 已构建并运行，进程 pid **21844 / 5520**，StartTime **2026-11-22 20:0x**。
- G 盘约 3.2GB 空闲（紧）；构建失败先看磁盘，再看 exe 是否被运行中的进程锁住（`os error 5`，先 `taskkill //F //IM winova.exe`）。

### C. 2026-11-22 已改动的功能（代码里，但多项**未经用户验收**）

| 功能 | 状态 | 关键文件 |
|---|---|---|
| 音量 HUD：点外面关闭 | 已写，**用户未确认** | `apps/dock/src/hud.rs`（卡内 50ms 计时器只读 `GetAsyncKeyState` + 光标，不注入） |
| 音量 HUD：超时关闭残留透明窗口 | 已修并逐帧截图验证 | `hud.rs`（`GHOST_OPACITY` 到阈值关掉 `DWMWA_USE_HOSTBACKDROPBRUSH`，下次 show 恢复） |
| 菜单栏图标：网络调小、语言调大、5 个字形换矢量 | 已重烘并接入 | `scripts/bake-symbols.py`、`apps/dock/src/menubar.rs`（`mod glyph` 已删，不再依赖 Segoe 字体） |
| 顶部菜单栏铺底 | 多轮实测，最终版见下 | `crates/muelle-shell/src/system.rs`、`menubar.rs`、`apps/dock/src/window_frame.rs` |
| Dock genie 动画 | **用户明确说没修好**（见 D1） | `apps/dock/src/flight.rs`、`app.rs`、`crates/muelle-shell/src/screen.rs` |
| 桌面右键菜单：系统灰菜单 → 自绘玻璃菜单 | 已接线，**用户从未验收** | `crates/win-context-menu/src/context_menu.rs`（`LiveMenu`）、`apps/dock/src/menu.rs`（多面板级联）、`desktop_shell.rs`、`desktop.rs`（`WINOVA_SYSTEM_MENU=1` 回退原生） |

### D. 未修好 / 未验证（交接重点，别当成已完成）

**D1. Dock genie 动画（最高优先，用户 20:04 原话「搞鬼呢，有时候窗口先打开出来然后再播放动画」）**

症状：点 Dock 图标还原窗口时，**真窗口已经完整打开，genie 动画才播放**。此前还依次报过：弹出的是软件图标而非窗口、Dock 提前变长且生硬、缩略图闪一下后图标才消失、连续最小化丢动画。这些在**同一会话里连报 4 轮**，每轮都改了代码并 rebuilt，但**每轮用户复测都说没修好**。接手者不要假设任何一条已验收。

已尝试、别重复的方向（详细时序/证据见 `.workbuddy/memory/2026-11-22.md`）：

1. 图标兜底 → 真实窗口：`Flight::restore_live()` 用最小化窗口的 DWM 缩略图 + worker 抓真实像素，删掉 `Snapshot::from_icon` / `App::icon_snapshot`。**未验证缩略图对最小化窗口是否真有内容**。
2. Dock 提前扩容：`slot_anim()` 加 `landing_pending: &HashSet<String>`，新 entry 等 landing 才 arm。外部测量显示窗口 rect 0–280ms 不动、297ms 才扩，玻璃宽度逐帧 1–2px —— **这条是唯一有硬证据、用户没再抱怨的**。
3. 图标/缩略图晚退场：`Flight::landing_opacity()` restore 全程 0；`start_restore_flight()` 入列即清 `minimized` + `sync_thumbnails()` + `refresh()`；`sync()` 用 `is_restoring()` 过滤。**用户复测仍说闪/晚消失**。
4. 并发动画：`CAPTURE_BUSY: AtomicU8` + `MAX_CAPTURES=4`；`Flight` 加 `stage: usize`；`App` 用 `flight_stages: Vec<FlightStage>` + `free_stages` 池（4 套）；`screen.rs` 的 `COPIER` 改 4 槽可借出池。**这是唯一有硬证据的**：`G:/Coding/tmp/concurrent-check.py` 连续最小化 3 个窗口，画布数 `2→4→6→0`，峰值 6 = 3 个飞行并发。
5. 最后一次（用户没复验就说没修好）：删掉 `RESTORE_LEAD=0.99`，`take_restore()` 只在 `Phase::Settling` 或 `finished` 才放行真窗口；`Flight::step()` 超时分支只有 minimize 才清 `restore_pending`。

**接手建议**：连续 4 轮失败说明对症状的定位有系统性偏差，别再盲改 UI 计时。重点怀疑 **UI 线程的 `Instant` 计时（350ms）与合成器 keyframes 时间基准不一致**，忙帧上可差上百毫秒。考虑：用合成器动画完成事件驱动真窗口还原；或用 stand-in 覆盖到真窗口确认已绘制再撤；或 restore 完全不用 strips，改成单张缩略图缩放 + 真窗口接管。**不要**再调渐变曲线找那条线（真身是 DWM 投影，已修）；**不要**按壁纸文件判断明暗。

**验证手段**（外部、不碰鼠标）：`G:/Coding/tmp/concurrent-check.py`（数 `WinovaFlight` 可见窗口判断并发飞行数）、`dock-width.py`（外部 `ShowWindow(SW_MINIMIZE)` 采样 Dock 宽度）、restore-timing 类脚本记录 `IsIconic` 与宽度先后、逐帧 `ImageGrab` + 开关 Winova 差分。**注意**：点击依赖真实 `GetCursorPos`，`PostMessage` 模拟不了；曾试的文件钩子 `test-restore.txt` 因 tick 只在 `animating` 时跑而触发不稳，已撤，别留回产品代码。

**D2. 桌面拖出到外部应用（未完成，最后一次改动引入回归）**

目标：桌面文件图标拖进 Windows Terminal，松手路径立即出现（无需点击）。对照基准：从 Explorer 原生拖进同一终端，路径立即出现。

- 当前状态：`SHCreateDataObject` 方案回归——`[drag] data hdrop=[]`、`effect=0`，终端直接拒绝。**第一步必须回滚**：`apps/dock/src/desktop.rs::start_drag_out` 里把数据对象改回 `DesktopDataObject { paths: paths.clone() }.into()`，删掉 `free_pidls(&pidls)`。回滚基线：`hdrop` 非空、`effect=1`、终端来取数据。
- 已知事实：桌面点击会把前台清空（`WS_EX_LAYERED|WS_EX_TRANSPARENT|WS_EX_NOACTIVATE` 落到壁纸宿主）；OLE 拖拽必须有前台才能捕获鼠标；`bring_to_front()`（desktop.rs）用 `AttachThreadInput` + `SwitchToThisWindow` 抢前台有效；数据确实送达终端（`GetData cf=15 ... caller_tid≠self`），但要点击终端**内容区**才显示，点标题栏不行。
- Windows Terminal 1.24 的 `_DragDropHandler` 会 `SetForegroundWindow` 再 paste，已知 issue #19934 在 1.25 preview（#20003）修。建议先把同文件拖进 Explorer 地址栏/记事本做隔离测试，再决定是不是终端版本上限。
- 失败过别重复：`CF_HDROP`+`CF_UNICODETEXT` 双格式、只 `CF_HDROP`、拖拽前激活目标、强设焦点、`AllowSetForegroundWindow(ASFW_ANY)`（E_ACCESSDENIED）、`SHCreateDataObject`。诊断开关 `WINOVA_DRAG_DIAG=1`。
- 红线：不注入、不模拟鼠标、`WM_DROPFILES` 注入禁止。

**D3. 桌面图标内联重命名打字（明确没修好，用户已叫停）**

用户原话：「还是有时候行有时候不行，得在其他地方正常把语言切换好以后才有几率正常输入」「你根本修不好……算了算了，先不搞这个了，这个你先记住还没有修好」。

场景：P3 接管模式（Explorer 退出），桌面图标按 F2 / Ctrl+Shift+N 内联重命名，英文有时能打有时不能，中文经常连候选窗都不弹。代码里已有但**无效**的改动（`apps/dock/src/desktop.rs`）：`set_editable()` 进编辑态清 `WS_EX_NOACTIVATE` + `SWP_FRAMECHANGED`；`begin_edit()` + `grab_keyboard()` 一次；`keep_keyboard()` 只有在 `desktop_foreground()` 为真时才守焦点；`grab_keyboard()` 只在 `GetFocus()!=自己` 时 SetFocus（避免每 16ms 拆 IME composition）。自测（SendInput 注入）**成功**：英文 `abc` 进框、中文 `nihao`→「你好」并真的改名；但**用户实测仍失败**——不要拿自测结案。

下一步方向（未做）：编辑态下完全停掉 `keep_keyboard` 抢夺，只靠 `begin_edit` 一次 grab，用 `GetGUIThreadInfo().hwndFocus` 而非前台类名判焦点；更彻底的方案是给编辑框做一个独立可聚焦小窗口（`WS_EX_LAYERED` alpha≈1、无 NOACTIVATE/TRANSPARENT）承接 `WM_CHAR`/`WM_IME`，文本回填到 `Edit`——IME 宿主是正常顶层窗口，不受 DComp/NOREDIRECTIONBITMAP 影响。`read_composition` 的 `GCS_RESULTSTR` 被处理两次，`WM_CHAR` 先到时会残留拼音字母（曾见 "jginhao 你好"），可在 composition 活跃期忽略可打印 WM_CHAR。诊断开关 `WINOVA_DESKTOP_KEYS=1`。

**D4. 其它未验收**：桌面右键自绘菜单（C 节）、HUD 点外面关闭（C 节）、输入法选择器"切换是否真改变目标应用输入法"未逐项核对（只验了弹菜单与不崩溃）、浅色主题下黑色 `_b` 图标未截图实测、P3 注册表/重启验证（未做，需用户单独点头）、杀 explorer 实测（未做）。

### E. 顶部菜单栏铺底规格（2026-11-22 历史记录；层级要求已被 2026-11-23 开头第 2 节覆盖）

原话复述：铺底**从导航栏顶端开始**，栏内 28px（`TOP_SCRIM_HEIGHT=28.0`）完成淡出，看不出边界；墨色与铺底**互补**——白图标→黑铺底、黑图标→白铺底；不要实体、不要均匀色带、不要模糊（DWM 模糊半径太宽，底部留清晰度断层）。

实现要点：`TOP_SCRIM_ALPHA=140`、`top_scrim_alpha()` 用 smoothstep（`1-t²(3-2t)`，两端斜率为 0 才不留边）；`top_backdrop_is_dark()` **读屏幕** y=2 那行 64 点取中位数，用 `wallpaper=(seen-wash*alpha)/(1-alpha)` 反解掉自己上帧画的铺底，`note_wash()` 在画前一刻记录；渐变归菜单栏窗口自己所有（桌面层不画，`build_scrim` 已删）；ink/符号位图/显示桌面竖条/岛全部由 `look.dark_backdrop` 一个变量决定。那条「明显的线」真身是 **DWM 窗口投影**，`window_frame::without_shadow()` 已加，菜单栏必须调用并传 `round=false`。

**坑**：壁纸文件不可信（屏幕是 WPE 动图，注册表指向 `img32.jpg` 但屏幕很暗）；读屏幕会把白色窗口算进去；壁纸自身每 4 行跳 2–4 单位，不要追；判「浅色」阈值 0.45。

### F. 红线（12 条，违反会被骂，完整版见 CLAUDE.md）

1. **不模拟鼠标/键盘**；验证只 `PostMessage` 自家窗口或截图。用户原话「不要动我鼠标你个傻逼」。
2. 不劫持/注入/改别人进程内存/API Hook（唯一例外 `WH_KEYBOARD_LL`）。
3. 不轮询系统状态、UI 线程不做 IO、不做实时高斯模糊、常驻外壳不引入 webview（例外 `apps/settings`）。
4. 工具只装 `G:/Coding`。
5. 视觉参数不让用户拍板（做成配置项），视觉改动每步出图。
6. **未明确确认前不改文件**；「选了某选项」≠ 批准。
7. 清单没做完不打包。
8. 审查清单 ≠ 授权删除；`legacy/` 不许删除非逐项点名。
9. 不装 glint/PowerToys/Everything。
10. 子代理不传 `models.json` 里的自定义模型 id（会走用户私人额度，已发生 HTTP 402）；不传 `model` 即继承主模型。
11. 背景单层，禁止叠加渐变光雾。
12. 不做壁纸层/桌面图标层——**已被 11-19 用户决定推翻**：桌面图标要做、WPE 兼容宿主要做，以本文 §0.1 为准。

### G. 下一个模型的第一小时

1. `cd G:/CodeProject/AdvancedUI && df -h /g` → `cargo check -p winova` → `cargo test -p winova && cargo test -p muelle-shell`。
2. 读本节 A–F（尤其 D1 未修好的 genie、D2 拖拽回归、C 节状态表）。
3. 读 `CLAUDE.md`（红线/构建/消息钩子）、`HANDOFF-CONTEXT.md` §7/§11（背景，注意过时结论）、`.workbuddy/memory/2026-11-22.md`（本会话全部排障细节）。
4. **先确认用户说的「没修好」测的是不是最新版**（pid 21844/5520，StartTime 20:0x）；如果不是，让他重启再测一次。
5. 需要动 Explorer / 注册表 / WPE 宿主前先问用户；视觉改动每步截图；不要把「实验成功」写成「产品完成」。

---

## 0. 一句话与现状

Winova 是一个「更好的 Windows」外壳：**一个常驻 Rust 进程**替换 Windows 任务栏和开始菜单，提供 **Dock、顶部菜单栏、Launchpad（全屏启动台）、音量/媒体/混音器 HUD**、**托盘宿主**，以及 **P3 登录 Shell 接管**（`Winlogon\Shell` 指向 Winova，guard 看门狗兜底）。底座 fork 自 **Muelle 0.1.9（MIT）**，Winova 本体以 **AGPL-3.0-or-later** 发布。

仓库**不是 git 仓库**（工作目录 `G:\CodeProject\AdvancedUI`，没有提交历史），改动只能靠本文和源码追溯。动手前先备份要改的文件。

### 0.1 用户 2026-11-19 定下的终局目标（这一段最重要）

用户要 **Explorer 完全退出**，由 Winova 接管整个桌面体验：

1. **桌面图标层**：图标显示、双击打开、拖放、右键菜单、重命名/删除/新建文件夹。
2. **显示桌面**：Win+D 语义；**导航栏（顶部菜单栏）最右侧要有「显示桌面」按钮**。
3. **Wallpaper Engine（WPE）动态壁纸必须继续可用**：Winova 要做兼容的 `Progman`/`WorkerW` 桌面宿主。
4. **文件管理器**：独立进程（**不嵌入 Dock**），要求 **Rust、无 GC、高性能、低内存、UI 好看、Explorer 基础完整度**；不要重复造轮子，能改现成项目就改；**明确排除 C#/.NET（GC）**；不喜欢 FFE 的 UI。
5. **内存目标**：**不含 WPE** 计算，至少低于 Explorer（用户口径 478MB 私有内存）；之后再优化到 macOS/Linux 水平。
6. **性能目标**：不能无缘无故卡顿/未响应；打开大目录要快。
7. 兜底：如果 WPE 兼容失败，用户接受**方案 B**——保留一个最小 Explorer 进程只做壁纸/图标，其余由 Winova 接管。**WPE 壁纸部分已实测成功（§5.11），方案 A 对壁纸成立；桌面图标层尚未实现。**

### 0.2 当前实机状态（2026-11-19 10:45 实测，硬判据）

| 项目 | 值 |
|---|---|
| `winova.exe` | pid **25012**，StartTime **2026-11-19 13:03:41**（13:00 修复后重新构建并启动，见 §6.1b） |
| guard | pid 在每次启动时不同，私有内存约 3 MB |
| `explorer.exe` | pid **10684**，StartTime 10:44:16，私有内存 **384.5 MB**（用户口径基线是 478MB） |
| `wallpaper64.exe` | pid **10480**，StartTime 10:44:15，私有内存 311.5 MB（**不计入 Winova 内存目标**） |
| Winova 窗口 | `WinovaWindow` **591504**、`WinovaMenuBar` **197378**、`WinovaLaunchpad` **198826**、`WinovaHud` **329392**，全部属于 pid 5928 |
| `Shell_TrayWnd` | hwnd **66050**，属于 **explorer pid 10684** —— 托盘宿主守卫生效，**没有劫持任务栏** |
| WPE 窗口树 | `Progman` 66156（explorer 10684）→ `WorkerW` 66208 → `WPEDesktopDX11Window` 1443414（WPE 10480） |
| release 产物 | `target/release/winova.exe`，**4,502,528 bytes**，mtime **2026-11-19 13:03**（含 §6.1b 的三处修复，当前运行的就是它） |
| `cargo check -p winova` | 通过，**零 warning**（2026-11-19 复验） |
| `cargo test -p winova` | **46 passed / 0 failed / 7 ignored**（2026-11-19 复验） |
| `cargo test -p muelle-shell` | **44 passed / 0 failed / 4 ignored**（2026-11-19 复验） |
| 磁盘 G: | 954G，已用 944G，**可用 11G（99%）** |
| 磁盘 C: | 224G，已用 221G，**可用 3.0G（99%，很危险）** |

> 窗口句柄每次启动都会变，不要把上面的 hwnd 当常量，只当「这一刻的证据」。

### 0.3 2026-11-19 已经完成、但**不在产品代码里**的实验

| 实验 | 结论 | 产物/证据 |
|---|---|---|
| **WPE 兼容宿主 Phase 0/1** | **成功**：停掉 Explorer 后，纯 Win32 `Progman`+子 `WorkerW` 宿主在 **2 秒内**被 WPE 认领，动画壁纸正常渲染；恢复 Explorer 后 WPE 重新挂载 | `spikes/wpe-host/`、`G:/Coding/tmp/wpe-phase1/result.json`、`docs/screenshots/wpe-phase1-contact.png` |
| **FFE 资源问题定位 + 补丁复测** | 原始 10k 目录：私有内存 1.4GB、空闲 CPU 50–68%；补丁后 **216MB、0.1–3% 单核**。但仍是 WebView2/JS GC，且用户不喜欢其 UI | `G:/Coding/src/ffe-bakeoff`、`G:/Coding/tmp/ffe-target/release/src-tauri.exe`、`.workbuddy/agent-status/ffe-patch-retest.md` |
| **Files（C#/.NET）bake-off** | 构建成功但启动失败（缺 MSIX 包身份）；**用户因 C#/.NET GC 直接排除**，已删残留 | `.workbuddy/agent-status/files-bakeoff.md` |
| **Rust 文件管理器调研** | 没有成熟稳定、独立验证过的 Rust 原生 Windows 文件管理器；**rustyfiles 最贴合**，但只有 12 天、自报数据；Atlas 第二、MTT 功能最全 | `.workbuddy/agent-status/rust-file-manager-survey.md`、`docs/screenshots/rust-filemanagers-contact.png` |
| **NTFS MFT 全盘枚举** | 管理员实测 C: **2,155,738 条（1,720,894 文件 / 434,844 目录）**，319 轮 ×1MiB，**5.584 秒**，**386,023.8 条/秒**，工作集 9.0MB | `spikes/index-probe/result.json` |
| **USN 增量读取** | **未通**：`FSCTL_READ_USN_JOURNAL` 返回 Win32 **87（参数错误）**，`bytes_read=0`；原因未定位 | 同上 |
| **多显示器 P0** | `displays.rs` 完成、10 个单测；**未接入现有窗口**（用户只有单屏，P1a 暂缓） | `crates/muelle-shell/src/displays.rs` |

### 0.4 产品代码的真实完成度（不要夸大）

> **最新一轮（2026-11-20 凌晨）的状态、证据与待办见 §6.1e**；§6.1d 是前一轮。下面这段是 2026-11-19 中午的原始快照，部分条目已被 §6.1d/e 更新（例如桌面图标层、Terminal genie 例外、输入法修复）。

- Dock / 菜单栏 / Launchpad / HUD / genie / 托盘宿主 / P3 代码**都已落地**，单测通过。
- **托盘宿主已在「Explorer 不在」的真机上跑过（2026-11-20）：壳子正常，图标出不来** —— 收不到标准 `NOTIFYICONDATAW`，见 §5.6.1。这是 P3 的前置阻塞项。
- **P3 没有真实重启登录验证过**。
- **桌面图标层 = 0 行代码**。
- **显示桌面按钮 = 0 行代码**。
- **文件管理器尚未选定、尚未接入**。
- 菜单栏托盘有 **8 个已确认的审查问题未修**（§5.5.1），用户已同意修。产品代码已于 2026-11-19 13:03 动过（§6.1b 三个 bug），但这 8 条**仍然未修**。

---

## 1. 用户是谁、怎么协作（不遵守会被骂）

- 产品负责人，中文交流，说话直接、节奏快，讨厌空话和「和稀泥」。设计感强，技术判断力强，会主动质疑选型。
- 理念：**更好的 Windows**，不是模仿 macOS Dock。三个硬指标：**美观 / 跟手 / 占用**。
- 他要**看到东西**，不是解释。视觉改动每一步出截图，正文压三五行。
- 他会因为「丑」直接骂（「贼鸡巴丑」），这是有效反馈，不是攻击；改就完了，不要辩解。
- 他反复强调「**不要重复造轮子**」：能改现成开源项目就改，没有合适的才自研。
- 他会追问「你为什么选这个」；选型要能给出硬数字和失败判据。

### 1.1 绝对红线（12 条，逐条来自用户原话；第 12 条已于 2026-11-19 改写）

1. **不要模拟点击 / 移动鼠标光标。** 原话「不要动我鼠标你个傻逼」。验证交互只用 `PostMessage` 给自己的窗口，或截图分析。
2. **不劫持、不注入、不改别人进程内存、不 API Hook。** 只用公开 API 和官方配置项（`Winlogon\Shell`、`Run` 键、AppBar 等）。
   - 唯一例外：`WH_KEYBOARD_LL` 低层键盘钩子（用户看过方案并同意），用于 Win 键开 Launchpad 和 Esc 关 HUD。它不注入、不改别人进程。
   - **WPE 兼容宿主也必须遵守**：只创建同名窗口/处理公开消息，不注入 `wallpaper64.exe`、不 Hook。
3. **不用定时器轮询系统状态**；不在 UI 线程做 IO / 缩略图解码；**不做实时高斯模糊**；常驻外壳不引入 webview；不每帧重建 text layout。
   - 现有少量 `SetTimer` 只用于动画/自隐藏（HUD 16ms 动画、Launchpad 关闭检测、菜单栏每分钟时钟），不是轮询系统状态，保持现状。
   - 常驻外壳不能有 webview；唯一例外是按需打开的 Tauri 设置应用（`apps/settings`）。
   - **文件管理器也要求无 WebView/JS GC**（用户对 WebView2 卡死有明确担忧）。
4. **所有工具必须装在 `G:/Coding` 内。** cargo home 在 `G:/Coding/rust/.cargo`。
5. **视觉参数不让用户决定**：做成可配置，默认值自己定；每一步出图。
6. **未明确确认前不改文件；「选了某个选项」不等于批准；说「先探讨」就只讨论。**
7. **清单没做完不打包。**
8. **审查清单 ≠ 授权删除。** `legacy/` 不许删，除非用户逐项点名。
9. 不要装 glint / PowerToys / Everything；**能用开源轮子就用开源**（许可必须允许修改与开源）。
10. **子代理当前是纯 API 计费**（已从 WorkBuddy 切到 Claude Code）；主/子代理同一模型，**不传 `model` 即继承主模型**。402/401 立即停，不要连续重试。旧「不要传自定义模型 id」的私人额度问题已作废。
11. 背景要干净：全屏/覆盖层只用**一层真实模糊 / 纯色 / 蒙版**，禁止叠加渐变光雾。
12. **桌面图标层 / WPE 兼容宿主（2026-11-19 改写）**：旧版「不做壁纸层、桌面图标层（用户用 Wallpaper Engine）」**作废**。现在**要做**桌面图标与 WPE 兼容宿主，但只能用公开 Win32 窗口契约（`Progman` / `WorkerW` / `0x052C`），不得注入 Explorer/WPE、不得 Hook、不得截屏伪装壁纸。若兼容失败，用户接受方案 B（保留最小 Explorer 只做壁纸/图标）。

### 1.2 汇报纪律

- 说「已完成 / 已打开」之前必须有**落在这次操作上的硬判据**：进程 `StartTime`、窗口句柄、像素值、测试输出。禁止单独出现「完成/成功」。
- 失败要如实说；「未验证」必须单独列出来，不要混在「已完成」里。
- 给清单，不要给文件；他要自己判断。
- 代码审查发现的问题要如实列出，不要因为「用户已同意修」就写成「已修」。

### 1.3 协作习惯

- **视觉需求第一步要参考图或先出候选让他指**，不要直接动代码靠反馈猜。
- 「别一直改文件了，我同意你就定下来」= 收尾信号：一次写完 → 同步 → 交付。
- **用户拍板过的数值 = 常量**，不要「顺手优化」。
- **不要自己发明约束**：用户没提的冲突就是不存在。
- 问「有没有 XX 推荐」= 要现成软件，不要自己造。
- 大工程先探讨、后开工；「批准」必须逐项，不能从「同意复测」推断「同意构建/安装/停 Explorer」。

### 1.4 2026-11-19 新增的硬约束（别再用旧红线挡）

- **Explorer 最终要完全退出**，Winova 接管桌面；不是「共存」的长期方案。
- **桌面图标必须做**，包括双击/拖放/右键/重命名/删除/新建文件夹。
- **顶部菜单栏最右侧加「显示桌面」按钮**（Win+D 语义）。
- **WPE 壁纸必须保留**，并且已经证明可以靠窗口契约实现。
- **文件管理器必须是独立进程、Rust、无 GC**，不嵌入 Dock；关掉 Winova 后 Explorer 能顶上来正常用（兜底兼容）。
- **不选 C#/.NET**；Files 已排除。
- **内存按不含 WPE 算**，目标是低于 Explorer。

---

## 2. 运行环境（2026-11-19 实测）

### 2.1 机器与系统

- Windows 11 Pro build **26300**，DisplayVersion **26H2**，1920×1080，DPI 100%，**单显示器**（多屏只能靠单测）。
- `explorer.exe` 当前仍在运行（pid 10684）；Winova 目前只是隐藏了任务栏。
- Wallpaper Engine **2.8.42**，`wallpaper64.exe -safe -silent -service`，pid 10480，服务 `Wallpaper Engine Service`（`wallpaperservice64.exe`）Auto/Running。
- WPE 安装目录 `G:\SteamLibrary\steamapps\common\wallpaper_engine`；当前壁纸是 scene 包（`...\431960\3823622478\scene.pkg`）。
- WPE 与 Winova 同为 Medium 完整性、session 1。**若 Winova 以管理员运行而 WPE 不是，`0x052C`（WM_USER 区间）可能被 UIPI 拦截**——这是产品化的硬条件。
- Rust + cargo（workspace edition 2024，`windows` crate 0.62），Node v24（设置页），Python 3.9 + Pillow（截图/像素分析），Git Bash（`G:\Coding\Git\bin\bash.exe`）。
- 从 bash 调 `pwsh` 会被安全策略拒绝，用 PowerShell 工具；PowerShell 命令里的 `$_` 会被 bash 展开，复杂脚本写成 `.ps1` 文件再 `-File` 执行。

### 2.2 磁盘（先看，别踩）

- **G: 954G，可用 11G（99%）**；release 构建还会吃 1–2G。
- **C: 224G，可用 3.0G（99%）**，非常危险：WebView2/浏览器/临时文件默认写 C。FFE 测量时必须把 `LOCALAPPDATA` 重定向到 G。
- 编译报 `os error 112` = 磁盘满，不是代码错。先 `df -h /g`；可清 `target/debug/incremental`（可重建），不要删用户文件。
- 已删过的残留：`G:/Coding/src/Files`、`G:/Coding/nuget`、`G:/Coding/dotnet`（大部分）、`G:/Coding/tmp/files-10k`、`files-bakeoff`。只剩 `G:/Coding/dotnet/sdk/10.0.403` 约 24KB 被句柄占用，重启后可删。

### 2.3 构建 / 运行 / 重启

```bash
cd G:/CodeProject/AdvancedUI
df -h /g /c                          # 先看磁盘
cargo check -p winova                # 日常检查
cargo test -p winova                 # 46 项 + 7 ignored
cargo test -p muelle-shell           # 44 项 + 4 ignored
cargo build --release -p winova
taskkill //F //IM winova.exe         # exe 在跑会锁构建（os error 5）；先杀 dock，guard 会恢复任务栏并退出
./target/release/winova.exe          # 常驻外壳
./target/release/winova-settings.exe # 设置（Tauri，按需）
```

- **重启顺序**：先 `taskkill` dock（内存大的那个），guard 会恢复任务栏并退出；再构建；再启动。启动后任务栏会被重新隐藏。
- 命令行入口见 `apps/dock/src/main.rs`：`--quit` / `--restore` / `--install-shell` / `--restore-shell` / `--autostart on|off` / `--guard` / `--usage-worker` / `--shell-worker`。
- 命令行走 Git Bash：Windows 斜杠开关（`/FI` `/PID`）会被 MSYS 当路径，用 `//FI` 或 `export MSYS_NO_PATHCONV=1`。
- **构建「无输出 + 非零退出」先怀疑沙箱**：关沙箱重试；真正的编译错误会有中文/英文诊断。

### 2.4 子代理（先看这条，别再踩）

- 当前环境是**纯 API 计费**；主代理和子代理用同一个模型，`~/.claude/settings.json` 里已配 `CLAUDE_CODE_SUBAGENT_MODEL`。**不传 `model` 即可继承**。
- 402/401 立即停，不要连续重试烧更多额度。
- 子代理自述「check 通过」**不可信**，必须自己编译复验：这一轮它漏过字段、参数个数不一致，`shell_startup.rs` 还留下一个「含空格路径被按空格切开」的真 bug（已修）。
- 子代理必须在 prompt 里要求每完成一个子任务重写 `.workbuddy/agent-status/<name>.md`（done / subtasks / stats / artifacts / known_issues）；主代理靠 mtime + 状态文件轮询，不靠返回值。
- 长任务后台跑并设 `max_turns`；验收用独立断言命令，不信它自述。

---

## 3. 进程、线程、窗口、渲染

### 3.1 进程模型

一个常驻 `winova.exe`：

- **UI 线程**：Dock、菜单栏、Launchpad、HUD、托盘宿主、所有 DirectComposition 对象（单线程 STA）。
- **guard 进程**：同一 exe 以 `--guard <pid>` 启动的看门狗（`apps/dock/src/guard.rs`）。dock 退出或连续 4 次无响应 → 恢复任务栏、恢复窗口转场；**P3 新增：如果 `Winlogon\Shell` 指向我们，先还原注册表并启动 `explorer.exe`**。
- **媒体线程**：`media.rs`，MTA，SMTC 事件驱动；**封面解码也在这条线程**。
- **截图线程**：genie 动画的屏幕抓取，一次性。
- **shell worker**：慢 shell 操作放独立进程（`--shell-worker`）。
- **hotkeys**：`WH_KEYBOARD_LL`（Win 键开 Launchpad、Esc 关 HUD）。

### 3.2 窗口表（类名可用于枚举测试）

| 类名 | 作用 | 样式要点 |
|---|---|---|
| `WinovaWindow` ×2 | Dock 的 visual + input 窗口 | topmost、toolwindow、noactivate、layered |
| `WinovaMenuBar` | 顶部菜单栏 + 下拉岛（只剩 AI 用量） | topmost；AppBar 预留工作区 |
| `WinovaLaunchpad` | 全屏启动台 | `NOREDIRECTIONBITMAP|TOOLWINDOW`，topmost 但排在 Dock 之下，隐藏时 SW_HIDE |
| `WinovaHud` | 音量/设备/混音器/媒体 HUD | topmost、toolwindow、noactivate，可接鼠标 |
| `WinovaSettings` | 设置应用（Tauri） | 独立进程 |
| `Shell_TrayWnd` | **托盘宿主**（只在 Explorer 不在时存在） | 隐藏的 0×0 窗口，仅用于协议 |
| `Progman` | **WPE 桌面宿主**（产品化后由 Winova 创建） | 全屏、`WS_POPUP`；子 `WorkerW` 挂 WPE |
| `WorkerW` | **WPE 壁纸父窗口** | `Progman` 的子窗口；WPE 会写 `GWL_EXSTYLE=0x080000A0`、`WallpaperEngineParent=1` |

### 3.3 渲染栈

D3D11（WARP）→ Direct2D → DirectComposition → DWM 合成。

- 模糊优先用 DWM host backdrop（`DWMWA_USE_HOSTBACKDROPBRUSH` + `CreateHostBackdropBrush`），**必须在 `CreateDesktopWindowTarget` 之前设置**，否则 backdrop 变黑。
- **`CompositionMaskBrush` 的 mask 对 host backdrop brush 不生效**；圆角裁剪用 `CreateGeometricClipWithGeometry`，并且**卡片高度变化时必须同步 `SetSize` 裁剪几何**，否则下半张卡没有模糊、透出后面窗口。
- 图标：一次解码成 GPU 纹理常驻；Dock 图标走 `gfx.icon_brush`（alpha bbox 裁剪 + 预乘 + 22.5% 圆角遮罩）。
- 文字：DirectWrite layout 缓存；不要每帧重建。

### 3.4 WPE 桌面宿主契约（2026-11-19 静态分析 + 实机验证）

WPE **不注入 explorer.exe**。开发者原话（Steam 讨论）：“Injection is not happening, I think all you'd need to do is make sure that a certain window hierarchy exists.” `wallpaper64.exe` 的宿主发现函数 `0x14003C840` 只做这些事：

1. `FindWindowW(L"Progman", NULL)`，找不到就失败。
2. 若旧宿主不是 `WorkerW`，向 Progman 发 `SendMessageTimeoutW(progman, 0x052C, wParam=0xD, lParam=1, SMTO_BLOCK, 2500ms, &out)`。
3. Win11 分支（本机走这条）：`FindWindowExW(progman, NULL, L"WorkerW", NULL)` 找子 WorkerW；再找 `SHELLDLL_DefView` / `SysListView32`（用于图标重绘，**允许为空**）。
4. 找不到宿主会重试约 **8.5 秒**（10×50ms + 20×300ms + 40×(SystemParametersInfo+50ms)）。
5. 认领后写 `SetWindowLongW(host, GWL_EXSTYLE, 0x080000A0)`、`SetPropW(host, L"WallpaperEngineParent", 1)`，并缓存宿主。

**静态分析没有发现 PID、进程名、explorer.exe 比较**；只认类名、父子关系、窗口尺寸、消息可达性。本机窗口类名是 **`WPEDesktopDX11Window`**（标题 `WPELiveWallpaper`），**不是**旧文档写的 `WPEVideoWallpaper`（那是另一种子窗口）。

**Phase 1 实测（2026-11-19 01:00:33–01:01:18）**：

- 停止 explorer 后 `Progman` 消失（`progman_gone=true`）。
- `spikes/wpe-host --host --seconds 45 --visible` 启动，pid 13168，创建 `Progman` hwnd 131668、子 `WorkerW` hwnd 199576。
- **t=2s** 时 WPE 已挂上：`wpe_window=132262`、`wpe_pid=11340`、`WorkerW ex=0x80000a0`、`WallpaperEngineParent=1`。
- 观察到 `0x052C wParam=0xd lParam=0x1`。
- 截图像素差：宿主画面 vs 恢复后画面平均差 **16.46**，**8226/20736** 个采样像素变化（确有壁纸渲染，不是黑屏）。
- 实验期间 Windows **自动重启了 Explorer（pid 20364）**，但它**没有抢走** harness 的 `Progman`。
- 恢复后：`Progman` 属于新 Explorer pid 21168，WPE 重新挂到新 `WorkerW` 132114（`wpe_window=132028`）。
- 截图拼图：`docs/screenshots/wpe-phase1-contact.png`；脚本 `G:/Coding/tmp/wpe-phase1/run.py`；完整状态 `G:/Coding/tmp/wpe-phase1/result.json`。

**产品化必须解决的问题**：

- Windows 会自动重启 Explorer（视为崩溃），产品化要处理**双 shell**：要么走 P3 `Winlogon\Shell` 让 Explorer 根本不启动，要么在 Winova 运行时持续抑制/接管，绝不能两套外壳抢 `Progman`/`Shell_TrayWnd`/工作区。
- 宿主窗口必须处理 `0x052C` 并返回 0；WPE 会自己写扩展样式和属性，**不要覆盖**。
- 如果 Winova 提权而 WPE 不提权，UIPI 可能拦 `0x052C`；产品化要保证完整性级别一致。
- 宿主窗口不应可见（壁纸窗口自己会渲染），Phase 1 用 `--visible` 只是为了截图确认。
- 当前 harness 在已有 `Progman` 时**默认拒绝**（exit 2），只有 `--force` 才覆盖；产品代码不要照搬 `--force` 的语义。

---

## 4. 代码地图

### 4.1 `apps/dock`（`winova.exe`）

| 文件 | 职责 |
|---|---|
| `main.rs` | 入口、单实例、COM、参数：`--quit` / `--restore` / `--install-shell` / `--restore-shell` / `--autostart on|off` / `--guard` / `--usage-worker` / `--shell-worker` |
| `app.rs` | App 状态机、窗口跟踪、Dock 渲染、事件分发、`Outside` 动作、genie 调度、配置热重载、**托盘宿主生命周期 `sync_tray`** |
| `menubar.rs` | 顶部菜单栏、AI 用量岛、**托盘图标 + 溢出面板**、AppBar |
| `launchpad.rs` | 全屏启动台（网格、搜索、IME、文件夹、拖出解散） |
| `hud.rs` | 音量 + 设备 + 混音器 + 媒体行 HUD |
| `media.rs` | SMTC 监听 worker、`Track`、传输控制、**专辑图读取/解码** |
| `hotkeys.rs` | 低层键盘钩子：Win → Launchpad；Esc → `hud::dismiss()`（不吞键） |
| `flight.rs` | genie 最小化/还原（常驻 `FlightStage` + DWM thumbnail 替身 + 抓屏） |
| `guard.rs` | 看门狗 + **P3 shell 还原兜底** |
| `window_frame.rs` | **DWM 外框统一入口** `apply(hwnd, dark, round)`（深色提示、无边框、圆角） |
| `gfx.rs` | D2D 文本/字形/图标/圆角遮罩 |
| `scene.rs` `assets.rs` | Dock 场景、主题、图标缓存 |
| `menu.rs` `multi_window_view.rs` `thumbnails.rs` `drop.rs` `strings.rs` `usage.rs` | 右键菜单、Alt+Tab 视图、缩略图、拖放、文案、用量 |
| `shell_work.rs` | 慢 shell 操作子进程 |

### 4.2 `crates/muelle-shell`（系统能力）

| 文件 | 职责 |
|---|---|
| `taskbar.rs` | 隐藏/恢复任务栏、`StuckRects3`、`TaskbarCreated` |
| `appbar.rs` | 工作区预留 |
| `tracker.rs` | 窗口枚举/过滤/最小化前矩形 |
| `status.rs` | 音量/静音 watch、网络、电池、隐私、任务栏按钮 |
| `apps.rs` / `icons.rs` / `icon_cache.rs` | 开始菜单与 AppsFolder 枚举、图标解码（`IconImage`：预乘 BGRA）、磁盘缓存 `WDI2` |
| `images.rs` | **WIC 图片解码**（专辑图）：内存 → 预乘 BGRA，最长边 128；`square()` 居中裁方 |
| `audio_devices.rs` | 输出设备枚举、`IPolicyConfig::SetDefaultEndpoint` 切默认设备（QI 拿指针，三 role 全设，失败走 `ms-settings:sound`） |
| `audio_sessions.rs` | per-app 会话枚举/合并（按 exe）、`set_volume`/`set_mute` |
| `screen.rs` | BitBlt 抓屏（复用 DIB + prewarm） |
| `launcher.rs` | 组合键打开系统面板/启动应用、隐藏图标浮层 |
| `autostart.rs` | `HKCU\...\Run` 自启 |
| `pins.rs` `files.rs` `recycle_bin.rs` `power.rs` `updates.rs` `watch.rs` | 固定、文件、回收站、能效、更新、注册表监听 |
| **`tray.rs`** | **托盘宿主：`Shell_TrayWnd` + `WM_COPYDATA` 解析 + 图标提取 + 点击转发 + Explorer 消失监听** |
| **`shell_startup.rs`** | **P3：读/写/还原 `Winlogon\Shell`、备份 JSON、`is_ours`、`explorer_running`、共存判断** |
| `displays.rs` | **多显示器 P0 基础层**：`Display`（device/primary/screen/work/scale）、`EnumDisplayMonitors` + `GetMonitorInfoW(MONITORINFOEXW)` + `GetDpiForMonitor`、`display_for_point/window/by_device`、`reconcile_plan`/`bar_rect`/`work_after_bar`。**未接入现有窗口**（P1 见 §11.7） |
| `policy-config`（workspace crate） | `IPolicyConfig` 声明移植（见 `docs/THIRD-PARTY.md`） |

### 4.3 `crates/muelle-core` / `muelle-config`

- `muelle-core`：`spring.rs`（临界阻尼弹簧）、`genie.rs`（形变曲线，`SLIDE_START=0.03`）、`layout.rs`（Dock 度量，`padding=12`）。
- `muelle-config`：配置结构 + `%APPDATA%\Winova\config.json`；旧目录 `Muelle`/`WinDock` 迁移。

### 4.4 实验 / spike / 外部副本（都不是产品代码）

| 路径 | 是什么 | 能不能动 |
|---|---|---|
| `spikes/index-probe/` | **独立 workspace**（自带 `[workspace]`），MFT/USN 探针；管理员实测数据见 `result.json` | 实验代码，可以继续改；不要并入主 workspace |
| `spikes/wpe-host/` | **独立 workspace**，WPE 桌面宿主 harness；`--selftest` 安全，`--host` 会创建 `Progman`/`WorkerW`，已有 Progman 时默认拒绝 | 实验代码；`--host` 前必须问用户 |
| `vendor/FileExplorer/` | FFE 原目录（GPL-3.0，118MB），**未接入、未修改** | 用户不喜欢其 UI；不要当产品 |
| `G:/Coding/src/ffe-bakeoff/` | FFE 的**可写副本**（有 `.git`），补丁与测量都在这里；**不是产品** | 可以继续实验；不要把它当 `vendor/` |
| `G:/Coding/tmp/ffe-target/release/src-tauri.exe` | 补丁版 FFE 产物（16,140,288 bytes） | 临时产物 |
| `G:/Coding/tmp/wpe-host-target/release/wpe-host.exe` | WPE harness 产物 | 临时产物 |
| `G:/Coding/tmp/index-probe-target/release/index-probe.exe` | MFT 探针产物 | 临时产物 |
| `G:/Coding/tmp/wpe-phase1/` | Phase 1 脚本、截图、`result.json` | 证据，别删 |
| `apps/settings` | Tauri 2 + React 设置页（唯一允许的 webview，按需启动） | 产品代码 |
| `scripts/` | 开发验证脚本（见 §9） | 产品辅助 |
| `docs/design/` | Launchpad 参考图 | 参考 |
| `docs/screenshots/` | 验证截图（可清理但别删证据） | 证据 |
| `legacy/` | 早期自研五 crate，**不许删** | 只读 |

---

## 5. 功能状态（逐项，含验证口径）

### 5.1 Dock（P1，完成）

- 贝塞尔放大、弹簧 hover、点击启动/切换/最小化、右键菜单、自动隐藏、AppBar 预留、任务栏隐藏与 explorer 重启后重新隐藏。
- 底板间距 `padding=12`，图标大小独立，圆角三档，描边只在毛玻璃模式。
- genie 最小化/还原；状态稳定，用户认可。
- **未做**：显示桌面按钮（用户要求在导航栏最右，不在 Dock）。

### 5.2 genie 最小化「闪一下」（已修，2026-11-18）

**用户原话**：「最小化窗口时窗口会闪一下，然后才开始播放动画。」

- 两个原因：①裸桌面 25–40ms（替身窗口现建）；②`SLIDE_START=0.15` 导致的 75ms 静止。
- 改法：`FlightStage` 常驻复用；`Flight::start` 先注册缩略图 + show 替身，overlay/截图排后；截图 worker 完成后 `PostMessage(FLIGHT_SHOT=WM_APP+10)`；`Copier` 复用 DIB + `prewarm`；`SLIDE_START` → 0.03。
- 结果：空隙 **17–20ms（1 帧）**；事件→起步 ~106ms → **~38ms**。
- **坑**：DWM 缩略图只有在「目标窗口可见 + 源窗口还在屏上」时才有画面；源最小化后注册、目标隐藏预注册、屏幕外预注册三种全空白。替身能盖住画面全靠 `MINIMIZESTART` 比窗口真正消失早到的那 10–25ms。
- **未验证**：还原飞行（`Flight::restore`）没实跑；多显示器；极端窗口可能空白。

### 5.3 Launchpad（完成）

- 7×5 网格、9 页左右；顶部搜索框（画出来的，不是控件），方向键/Enter/Esc/滚轮翻页。
- 文件夹：拖到应用上成组，持久化到 `%LOCALAPPDATA%\Winova\launchpad.json`；进文件夹后把应用**拖出网格**即移出，只剩 1 个自动解散。
- 选择态光环 88px，图标 70，几何/尺寸/偏移同源。
- 背景：DWM host backdrop + 单层纯色压暗（`rgba(4,10,12,58)`；失败 `rgba(6,12,14,232)`）。不做截图、**不要往截屏方向改**。
- 窗口 topmost 但排在 Dock 之下（`SetWindowPos(Some(owner))`）；打开时 `force_foreground`（AttachThreadInput + SetForegroundWindow + SetFocus），`WM_MOUSEACTIVATE` 返回 `MA_ACTIVATE`。
- 搜索框 IME：处理 `WM_IME_*`，`ImmGetCompositionStringW` 读组字，`ImmSetCompositionWindow` 定位候选框，提交后 80ms 内忽略 `WM_CHAR` 防重。**没有这段时中文输入「点了没反应」。**

### 5.4 HUD v2（音量 / 设备 / 混音器 / 媒体）

卡片 **304 宽**，右上角（距右 16、距顶 38），圆角 13，**不透明、无描边**。

- **颜色必须取 Winova 自己的主题**：`hud::start(&gfx, &theme)`，`theme` 与 Dock/菜单栏同一个 `Theme::for_config(...)`；浅色主题用 `Ink::Dark`。用户两次骂过「样式根本就不统一」「UI 是什么颜色是根据我们 Winova 里面的底色控制的」。
- 版式：喇叭 16..38 → 「音量」11.5pt → 数值 22pt 右对齐 → 进度条 y=48 高 6 → 1px 分隔线 y=68 → 设备行 y=74 高 30（整行可点，hover 高亮）→ 展开设备列表（每行 32，最多 4 行 + 滚轮）→ 混音器 → 媒体行 58。
- **设备切换**：`audio_devices::set_default` 用未公开 `IPolicyConfig::SetDefaultEndpoint`（用户批准 + 要求兜底）。
  - **必须 QI 拿 `IPolicyConfig` 指针**，不能拿 `IUnknown` 指针去 `vtable.add(13)`：对象把接口实现成 tear-off 指针，错槽返回 `0x32`（Win32 错误码），`>=0` 会误判成功 → 点了没反应。
  - 三个 role 全设（console/multimedia/communications）；失败 `ShellExecuteW("ms-settings:sound")`。
  - 测试：`cargo test -p muelle-shell` 里 `switching_to_another_device_takes_effect` 真实往返。
- **混音器**：设备行下方长出应用音量；默认只列 `active`，底部「全部应用 +N / 只看正在播放」切换；每行 20px 图标 + 名字 + 4px 音量条（拖动写 `ISimpleAudioVolume::SetMasterVolume`）+ 喇叭/静音。
  - 后端 `audio_sessions.rs`：按 exe 小写路径合并（音量 max、静音 and、active or），排除 pid 0 / 空 identifier / `c:\windows\system32\`。
  - 坑：`devices_layer` 收起时必须 `SetIsVisible(false)`，否则卡片长高后设备行从混音器下面透出来。
- **媒体行（2026-11-18 晚重做，用户要求）**：
  - 用户给了两张图：**旧的「标题栏 + 内层卡片 + 居中按钮条」不要了**；要 Windows 11 快速设置那种**一行**：左边圆角封面，中间标题（粗）+ 艺术家（暗），右边 ⏮ ⏸ ⏭。
  - 现在：封面 44×44 圆角 11（`MEDIA_ART`），真实**专辑图**；文字 x=70；标题 13pt 粗，艺术家 11.5pt 62% 不透明；传输按钮 26px 槽，右对齐，禁用 0.32。
  - **专辑图管线**：`MediaProperties.Thumbnail()` → `OpenReadAsync` → **WinRT 流不是 `Send`**，所以在完成回调里用 `CreateStreamOverRandomAccessStream` 转成 COM `IStream` 同步读字节；只有 `Vec<u8>` 跨线程 → `images::decode`（WIC，最长边 128）→ `images::square` → 发布 `Artwork { token, image }`。`Track.art` 只带 token，UI 用 token 变化换 brush，避免每帧克隆图片。
  - 占位：深青 `rgb(10,74,84)` + 白色音符。
  - **切歌封面延迟（2026-11-18 修复）**：旧实现把「读元数据 → 下载并解码封面 → 发布 Track」放在同一个同步步骤，解码期间 UI 仍拿着上一首的快照，所以标题和封面都慢，封面尤其明显。现在 `media.rs` 分两阶段：
    ① `read_metadata` 先把 title/artist 更新、把 `art` 清 0，**立刻发布**（HUD 马上切到占位图）；
    ② `apply_artwork` 解码完成后再发布一次带新 token 的 Track。
    另外切歌后 **2 秒 settle 窗口**内会继续重读缩略图，专门接住「标题先到、封面后到」的播放器。
  - 验证：网易云音乐（`cloudmusic.exe`）真实 SMTC，`凶星退散 / 揽佬SKAI ISYOURGOD`，封面、标题、艺术家、三按钮全部正确；`cargo test -p winova transport_round_trip -- --ignored` 实测暂停(5) → 播放(4) → 暂停(5)。
  - **切歌验证（2026-11-18）**：`cargo test -p winova switching_track_publishes_text_before_the_cover -- --ignored --nocapture` 实测 `69ms title="World Is Mine" art=0 image=false` → `74ms art=2 image=true`；HUD 截图序列也拍到「旧封面 → 占位音符 → 新封面」，见 `docs/screenshots/verify-switch-before.png` / `verify-switch-placeholder.png` / `verify-switch-after.png`。
- 交互：喇叭切静音；进度条拖动调音量；设备行展开；设备行切换默认；媒体按钮控制播放；`TrackMouseEvent(TME_LEAVE)` 跟踪指针，指针在卡内且列表展开时保持常显，离开 2.8s 淡出并收起。
- **传输按钮命中（2026-11-18 修）**：三个按钮原来全部点不中。`press()` 用 `BASE_HEIGHT + 设备列表高度` 估算媒体行 y，实际在 `mixer_top() + mixer_height()`；只要混音器里有 app，媒体行就整体下移。现在 `media_top()` 是视觉与命中的唯一来源，`media_control_at()` 是纯函数并配 4 个单测；`media.rs` 命令转发去掉一次 fallible 的 `GetCurrentSession()` 比较，只认 `target == generation`。实测：用 PowerShell `Windows.Media.Playback.MediaPlayer` 起一个静音 SMTC 会话，PostMessage 点 HUD 播放键，状态 4→5→4（Playing→Paused→Playing）。
- **混音器 >4 行（2026-11-18 验证）**：`scripts/fake-audio.ps1` 复制 `powershell.exe` + 静音 WAV 造 6 个假 app。实测 4 行上限、滚轮每次一行、滚动钳制、「全部应用 / 只看正在播放」双向切换、`+N` 只统计未播放 app。顺手修了三个 bug：拖动后滚动条回弹（`drag_session_to` 同步 `self.sessions`）、静音后列表跳回顶部（`refresh_sessions` 保留并钳制 scroll）、拖动解静音后条形/图标不刷新（mouse-up 重建）。底部新增「还有 N 个」滚动提示，`+N` 语义不变。
- **Esc**：`hotkeys.rs` 里 `WM_KEYDOWN` + `VK_ESCAPE` + `hud::visible()` → `hud::dismiss()`，**不吞键**（HUD 从不拿焦点，没资格消费 Esc）。
- **已知未修**：HUD 不跟随系统明暗/透明效果变化重启（§5.5.1 第 4 条）。

### 5.5 菜单栏（媒体已移出）

- 右侧从外到内：时钟 / 控制中心 / 隐私指示 / 搜索 / 网络 / 音量 / 电池 / 输入语言 / **托盘图标** / 隐藏图标 / 任务视图 / 小组件。
- 搜索图标 → Launchpad；日期 → `Win+N`；网络/电池 → `Win+A` 系统面板；音量图标 → `hud::poke()`。
- **中间岛只剩 AI 用量**（2026-11-18 用户要求「去掉导航栏中间的媒体显示，因为我们已经有了」）。
  - 音乐 compact 条、展开播放面板、`Island::Music`、`IslandAction::Media`、经菜单栏的传输控制全部删除；媒体只在 HUD 里出现。
  - `WM_APP+28`（`MEDIA_CHANGED`）和 `WM_APP+60`（`SHOW_PANEL` 截图钩子）一并移除。菜单栏不再创建 `media::Watch`，少一条 SMTC 订阅和解码线程。
  - `aiUsage` 仍是开关；没有 active provider 时中间没有岛，usage trigger 会自己居中。
- **托盘图标**：16px、间距 6，按应用添加顺序；左键 `WM_LBUTTONUP`、右键 `WM_RBUTTONUP` 转发给应用。
- **托盘溢出层（2026-11-18 完成，纯单测）**：
  - `tray_layout(total, available, side, gap)` 纯函数决定可见/隐藏；隐藏项保留原始索引，点击时把 `(original_index, WM_LBUTTONUP)` 放进 `pending_tray`，由 `app::menu_bar_clicked` 转发，不会错位。
  - 放不下时在可见图标左侧画 20px 溢出按钮（Segoe Fluent `\u{E712}`）；点击开面板，再点关。
  - 面板右对齐、4 列 × N 行、28px 槽、16px 图标、8px padding，绘制用 `island_surface`，宽度/位置按屏幕钳制（`tray_panel_grid`）。
  - 面板与 AI 用量岛互斥；`pointer_moved` 离开锚点/面板、`WM_MOUSELEAVE`、外部点击、`WM_NCHITTEST` 都关面板。
  - `set_tray` 会关面板并 bump `tray_revision`；`tray_at` 先查面板命中，再查可见图标。
  - **点击转发（2026-11-18 修）**：`MenuBar::click` 不再直接调 `app::tray_activate`（那会在 `with_app` 闭包里二次借用 `APP`，点击被静默丢弃）。现在只写 `pending_tray = Some((index, WM_LBUTTONUP))`，由外层 `app::menu_bar_clicked` 在同一个借用里转发；右键同理，并在面板打开时关闭面板。点击栏下方空白也会关面板。
  - **限制**：真实托盘图标只在 Explorer 不在时出现，本轮只有 10 个单测 + 代码审查，没有真实图标场景；没有 `menu_bar_show_tray` 截图钩子。

#### 5.5.1 已确认但**未修**的 8 个审查问题（用户已同意修，产品代码尚未动）

| # | severity | 问题 | 位置/后果 |
|---|---|---|---|
| 1 | 中 | 托盘布局的 `available` 把右侧状态项也算进去，且顺序把托盘放在最右侧；托盘图标一多会把状态项（时钟/网络等）挤出，托盘自己占最右 | `menubar.rs` 的 `trigger_layout` / `tray_layout` 调用处 |
| 2 | 中 | `tray_at` 对可见图标只判 x/宽度，缺 **y 上界**；面板展开时右键/点击可能误命中可见图标 | `menubar.rs::tray_at` |
| 3 | 中 | 菜单栏因主题/配置重建后，`tray_watch` 和 `TrayHost` 仍绑**旧 HWND**；托盘通知继续发到已销毁窗口 | `app.rs` 重建菜单栏路径 |
| 4 | 中 | HUD 只在自己 `glass`/`glass_opacity` 变化时重启；**系统明暗/透明效果变化**（非 Winova 配置）不会重启，颜色/模糊不跟随 | `app.rs` 配置热重载 / `hud::restart` 触发条件 |
| 5 | 低 | `pending_tray` 在 `refresh`/`click` 失败后可能残留，下一次点击会转发旧索引 | `menubar.rs` |
| 6 | 低 | 托盘面板在 `hide` / auto-hide 收起后仍保持打开状态，下次显示可能残留 | `app.rs` 隐藏路径 |
| 7 | 低 | 溢出按钮的 slop 与外部点击 hook 的 span 不一致，边缘点击行为不统一 | `menubar.rs` `triggers_span` / 外部点击 |
| 8 | 低 | zone 顺序导致溢出按钮边缘可能先命中相邻托盘图标 | `menubar.rs` 命中顺序 |

> 这些是 2026-11-18 代码审查的结论，不是猜测；修的时候要补单测，并保持 §10.24/§10.25 的借用与指针离开规则。

### 5.6 托盘宿主（代码完成；2026-11-20 真机跑过，图标仍出不来）

`crates/muelle-shell/src/tray.rs`。

- **只在 Explorer 不在时**注册类名 `Shell_TrayWnd`：`FindWindowW` 有窗口就拒绝启动（否则会劫持所有应用的新托盘图标）。
- 创建一个隐藏的 0×0 `WS_POPUP` 窗口；`Shell_NotifyIconW` 通过 `WM_COPYDATA` 把 `NOTIFYICONDATAW` 发过来。
- 解析：`dwData` = NIM_ADD(0)/MODIFY(1)/DELETE(2)/SETFOCUS(3)/SETVERSION(4)。
  - **32 位 vs 64 位发送方**：两个 `cbSize` 在不同位宽下相同，单看大小无法区分；先按 64 位偏移解析，用 `IsWindow(hWnd)` 判断是否可信，不可信再按 32 位解析。字段偏移见 `Layout` 常量（64 位：hWnd 8、uID 16、uFlags 20、callback 24、hIcon 32、szTip 40、state 296、version 816、guid 952；32 位整体前移 4 字节）。
  - `NIF_TIP` 读 128 wchar；`NIF_STATE & NIS_HIDDEN` 读可见性；`NIF_GUID` 且 GUID 非全零才用 GUID 作身份，否则用 `(hWnd, uID)`。
  - `NIF_ICON`：`GetIconInfo` + `GetDIBits` 32bpp → `icons::from_pixels`（预乘/旧 alpha 修复/裁边）。**不要保留 `hIcon`**。
- 点击转发：version ≥ 4 → `wParam = (event << 16) | (id & 0xFFFF)`，`lParam = MAKELPARAM(cursor)`；version < 4 → `wParam = id`，`lParam = event`。这是协议本身要求的「模拟」，不是模拟输入。
- **`announce()`**：向 `HWND_BROADCAST` 发 `TaskbarCreated`，让已在运行的应用重新添加图标（Explorer 启动时也这么做）。
- **Explorer 消失监听** `Watcher`：`SetWinEventHook(EVENT_OBJECT_DESTROY, ..., WINEVENT_OUTOFCONTEXT|WINEVENT_SKIPOWNPROCESS)`，只处理类名 `Shell_TrayWnd`，向菜单栏 post `TRAY_CHANGED (WM_APP+29)` → `app.sync_tray()` 创建宿主。
- **Explorer 回来**：窗口收到 `TaskbarCreated` → 置 `explorer_returned()` 标志 → `sync_tray` 丢掉宿主、`taskbar::give_back_on_exit()`、注销 AppBar、隐藏 Dock/菜单栏（「两套 shells 不抢工作区」）。
- 已验证：运行中 `Shell_TrayWnd` 属于 `explorer.exe`（2026-11-19 复验 pid 10684）——宿主没有创建第二个，守卫逻辑生效，没有劫持；7 项协议单测；1 项**手动端到端**（`cargo test -p muelle-shell copy_data_adds_and_removes_an_icon -- --ignored`）：自建 `WinovaTrayProbe` 类窗口 → `SendMessageW(WM_COPYDATA)` 带真实 `HICON` → 图标解码成功 → `NIM_DELETE` 移除。**没有用 `Shell_NotifyIconW` 走真实 Explorer 路径，也没有在 Explorer 不在时跑过。**

#### 5.6.1 2026-11-20 真机实测：能建壳，收不到可用图标

做法：`taskkill /F /IM explorer.exe`，Winova 已在跑（`takeover_enabled`），带 `2> logs/tray-diag.log` 启动以便拿到 `eprintln`。

**接管本身是好的**：杀 explorer 后 **0.5 s 内** `Progman` 和 `Shell_TrayWnd` 都转到 `winova.exe`；桌面图标 12 项、Dock、菜单栏、WPE 锦鲤壁纸全部正常，无黑块。Winova 私有内存 45.8 MB（此时 explorer 不在）。

**修掉两个真 bug：**

1. **托盘宿主无限重建**（`apps/dock/src/app.rs::retake_taskbar`）。原来每次都 `self.menubar = None` 再造一个，菜单栏 HWND 每 600 ms 变一次；`sync_tray` 用这个 HWND 判断宿主是否有效，于是托盘宿主被销毁重建、`announce()` 再广播、再触发 `TASKBAR_TIMER`、再重建 —— **6 秒 50 轮**，句柄持续泄漏，每个新宿主的图标列表都从空开始。现在只在菜单栏真的缺失时才创建。
2. **`WM_COPYDATA` 返回 0**（`crates/muelle-shell/src/tray.rs::tray_proc`）。`Shell_NotifyIcon` 把返回值当成功标志，我们把每次调用都答成「失败」。改成返回 `LRESULT(1)`（Explorer 的行为）后，应用开始真的送图标句柄（`hIcon` 从 0 变成非零）。

**仍然失败的根因：收到的东西不是标准 `NOTIFYICONDATAW`。**

- 真机上收到的两类：
  - `verb=0 cb=64 size=40`：`cbSize` 声称 40 字节，按 32 位偏移刚好解出 `hWnd / uID=0 / uFlags=0x3 / hIcon=伪值`。`hIcon` 是 **986 这种无效值**，`GetIconInfo` 直接失败。payload 后面跟的是 `1920 / 1080`（屏幕尺寸）和两个 64 位指针 —— **不是托盘结构，是某个应用发给 `Shell_TrayWnd` 类名的私有消息**。
  - `verb=1 cb=1484 size=880096291`（`0x34753423` = ASCII `#4u4`）：完全私有格式，`parse` 必然失败。11 个应用 × 多轮，和托盘无关。
- **一个真正的 `Shell_NotifyIcon` 都没有**：Windows 11 上非打包应用的托盘调用很可能不走 `WM_COPYDATA` 到 `Shell_TrayWnd`（走 COM / 内部代理），或者它们收到 `TaskbarCreated` 后并没有重发。

**结论**：壳子是好的（类名守卫、协议解析、点击转发都在），**协议层没通**。下一步要确认 Win11 的 `Shell_NotifyIcon` 实际路径（可用 API Monitor / ETW 抓一个已知有托盘的进程），再决定是补 COM 支持还是换方案。**在打通之前，P3 不能装 —— 登录后托盘是空的。**

调试期在 `tray.rs` 留了 `[tray-diag]` 日志（`host created` / `announce` / 每条 `copy` 的 verb/cb/size/flags/head hex / `icon_image` 失败原因）。找到根因后删掉。

### 5.7 P3：Explorer 退出（代码完成、未在真实登录路径验证）

- `crates/muelle-shell/src/shell_startup.rs`：
  - 读写 `HKCU` / `HKLM` 的 `Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`，优先 HKCU（无需管理员），HKLM 写失败记为 `Denied`，不 panic。
  - `install(program)`：先备份（`%LOCALAPPDATA%\Winova\shell-original.json`，原子写 `.tmp` → rename），再写两个 hive；**重复 install 不覆盖备份**（否则会把我们自己的值当成原始值）。
  - `restore()`：按备份还原；原来没有值就删除值；删备份；幂等。
  - `quote()`：含空格加引号；`command_path()` 去引号、去参数；未加引号但以 `.exe` 结尾的整串当路径（修复过一个真 bug：`C:\Program Files\...` 被按空格切成了 `C:\Program`）。
  - `explorer_running()`：ToolHelp 快照找 `explorer.exe`。
  - `foreign_shell_present(pid)`：`Shell_TrayWnd` 存在且不属于我们。
- CLI：`winova.exe --install-shell` / `--restore-shell`（**没有自动安装**；必须用户明确要求才跑）。
- guard：`restore_desktop()` 里加 `restore_shell()`——**仅当 `is_ours(current_exe)`** 才还原注册表并 `Command::new("explorer.exe").spawn()`。没安装过的普通运行完全不动注册表。
- 共存：见 §5.6 的 `explorer_returned` 分支。
- 已验证：9 项单测（引号、写/删、安装→还原、原来不存在则删除、REG_EXPAND_SZ 读取、空程序拒绝、路径解析、日期）。
- **未验证**：真实写 HKCU Winlogon、重启登录、UAC 提权路径、Windows 更新后是否被重置、guard 真的拉起 explorer。
- **与 WPE 的关系**：P3 让 Explorer 根本不启动，是解决「Windows 自动重启 Explorer / 双 shell」的正路；但必须先完成桌面图标层和托盘宿主真实验证，否则登录后桌面是空的。

### 5.8 设置页

Tauri 2 + React，按需启动。配置字段见 `muelle-config`。外观热重载会重建菜单栏/场景（几百毫秒 CPU 正常）；HUD 在 `glass`/`glass_opacity` 变化时 `hud::restart`。

### 5.9 窗口外框（DWM，2026-11-18 完成，观感未验证）

- 新增 `apps/dock/src/window_frame.rs`：唯一入口 `apply(hwnd, dark, round)`，只设三个属性：
  - `DWMWA_USE_IMMERSIVE_DARK_MODE`（跟随 Winova 主题，不跟系统主题单独走）
  - `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`（去掉 1px 边框）
  - `DWMWA_WINDOW_CORNER_PREFERENCE`（Dock/菜单栏/HUD 用 `DWMWCP_ROUND`；Launchpad/Genie 用 `DWMWCP_DONOTROUND`）
- 调用点：Dock visual/input（创建 + 主题重建）、菜单栏（创建 + `apply_look` 主题变化）、HUD（创建/重启）、Launchpad、Flight overlay/stand-in。跳过不可见托盘宿主和独立设置进程。
- 所有返回值 `let _ =` 吞掉；Windows 10/不支持该属性的窗口只是不生效，不会崩。
- **读回证据（2026-11-18，`DwmGetWindowAttribute`）**：菜单栏 / HUD / 两个 Dock 窗口的 `dark=1`、`corner=2`（ROUND）；Launchpad / Flight 的 `corner=1`（DONOTROUND），`dark=0`（创建路径只有系统主题）。`DWMWA_BORDER_COLOR` 读回 `E_INVALIDARG`（该属性对这些窗口不可读，写入是否生效无法证明）。
- **已知限制**：`WS_EX_NOREDIRECTIONBITMAP`/分层窗口没有非客户区，DWM 可能忽略深色提示和圆角；最可能可见的是去掉边框。截图 `docs/screenshots/frame-before.png` / `frame-after.png` / `frame-after-hud.png` / `frame-after-launchpad.png` 已拍，肉眼差异很小。
- **不要**把 `DWMWA_USE_HOSTBACKDROPBRUSH` 从这里设置：它必须保持在 `CreateDesktopWindowTarget` 之前，现有顺序不能动。

### 5.10 多显示器 P0（基础层完成，未接入）

- `crates/muelle-shell/src/displays.rs`：`Display { device, primary, screen, work, scale }`、`EnumDisplayMonitors` + `GetMonitorInfoW(MONITORINFOEXW)` + `GetDpiForMonitor`、`display_for_point/window/by_device`、纯函数 `reconcile_plan` / `bar_rect` / `work_after_bar`，10 个单测。
- **不改现有窗口代码**；HUD/菜单栏目前仍只在主屏（`primary_monitor()` 硬编码）。
- 用户只有单屏，P1a（每屏菜单栏/AppBar）暂不做；P0.5（HUD/Launchpad 跟随活动屏或主屏）仍是待办。

### 5.11 WPE 兼容桌面宿主（Phase 0/1 完成，未产品化）

**结论：可行，且已在实机验证壁纸能渲染。** 但这只是实验代码，不在 `apps/` / `crates/` 里。

- 研究依据：`.workbuddy/agent-status/wpe-host-research.md`（反汇编 + 实机窗口树）。
- Harness：`G:\CodeProject\AdvancedUI\spikes\wpe-host`（独立 crate/workspace，`windows = "=0.62.2"`）。
  - `--selftest`：注册唯一类名 `WinovaWpeProbe`/`WinovaWpeProbeChild`，创建隐藏窗口，PostMessage 给自己验证 `0x052C` 路径；PASS 退出码 0。安全，不碰 Explorer/WPE。
  - `--host`：注册真实 `Progman`/`WorkerW`；已有 `Progman` 时**默认 exit 2 拒绝**，只有 `--force` 放行；`--visible` 显示窗口，`--seconds N` 定时退出。
  - 构建：
    ```bash
    cd G:/CodeProject/AdvancedUI/spikes/wpe-host
    CARGO_TARGET_DIR=G:/Coding/tmp/wpe-host-target cargo build --release --offline
    ```
    产物 `G:/Coding/tmp/wpe-host-target/release/wpe-host.exe`（194,048 bytes）。
- **Phase 1 结果**（详见 §3.4）：t=2s WPE 已挂；`0x052C` 收到；画面变化 8226/20736 像素；恢复 Explorer 后 WPE 重新挂载。
- **副作用**：Windows 自动重启 Explorer（pid 20364）并打开空白窗口；虽然没抢走 harness 的 Progman，但产品化必须处理自动重启/双 shell。
- **产品化待做**：
  1. 把 `Progman`/`WorkerW` 创建搬进 `winova.exe`（新模块，建议 `apps/dock/src/desktop_host.rs` 或 `muelle-shell` 子模块），生命周期跟 UI 线程。
  2. 决定桌面图标层：自绘 D2D 图标窗口（推荐，和 Winova 视觉统一）还是 `SysListView32`（能复用系统图标行为，但样式难控、且属于 shell 内部协议）。**用户要求图标好看，倾向前者。**
  3. 处理 WPE 重试约 8.5s、Explorer 自动重启、UIPI 完整性一致。
  4. 与 P3（不启动 Explorer）联调：登录后先有桌面层，再让 WPE 挂上。
  5. 提供回滚：宿主失败时恢复 Explorer，不能留下黑桌面。

### 5.12 索引（MFT 实测成功，USN 增量未通）

`spikes/index-probe`（独立 workspace，自带 `[workspace]`，不并入主 workspace）。

- 管理员实测 C:（`result.json`，2026-11-19）：
  - `CreateFileW("\\.\C:", GENERIC_READ, ...)` **成功**（提权终端）。
  - `FSCTL_ENUM_USN_DATA`：**2,155,738 条**（1,720,894 文件 / 434,844 目录），319 轮 × 1MiB，**5.584 秒**，**386,023.8 条/秒**，`malformed_records=0`，`reached_eof=true`。
  - 工作集 **9.0 MB**，峰值 **10.1 MB**。
  - USN journal：`journal_id=133904831558859101`，`first_usn=121044992000`，`next_usn=121290601752`。
- **`FSCTL_READ_USN_JOURNAL` 失败**：Win32 **87（参数错误）**，`requested_start_usn=121289553176`，`bytes_read=0`，`records=0`。原因未定位；**不要声称增量索引已完成**。
- 解析器单测 5 个通过（中文名、8 字节对齐、截断记录、坏 offset、JSON 转义/代理对）。
- 构建：
  ```bash
  cd G:/CodeProject/AdvancedUI/spikes/index-probe
  CARGO_TARGET_DIR=G:/Coding/tmp/index-probe-target cargo build --release --offline
  G:/Coding/tmp/index-probe-target/release/index-probe.exe --volume C   # 需要管理员
  ```
- **产品含义**：常驻 Shell 进程是 Medium 完整性，**不能自己提权扫全盘**；要么一次性安装提权 helper/service（Everything 模式），要么退回用户级目录遍历 + `ReadDirectoryChangesW`。**别在 UI 线程遍历。** 架构决策未做。

### 5.13 文件管理器选型（关键，尚未定案）

#### 用户要求

- **Rust、无 GC**（明确不要 C#/.NET；对 WebView2 卡死有实际经历和担忧）。
- 独立进程，**不嵌入 Dock**；关闭 Winova 后 Explorer 能顶上来。
- 高性能、低内存、打开大目录不未响应；Explorer 基础完整度（标签/拖放/右键/预览/搜索/复制进度）；**UI 要好看**。
- 不要重复造轮子；能改现成项目就改；没有合适的才自研。
- **不喜欢 FFE 的 UI**。

#### 已跑过的 bake-off

**FFE（Tauri 2.5 + Rust 后端 + React/Vite + WebView2，GPL-3.0）**

- 原始测量（10k 空 txt）：7 进程（6 WebView2），私有内存 **T+15s 1655.6 MiB / T+105s 1296.8 MiB / T+135s 1396.6 MiB**，空闲 CPU **49.5–64% 单核**，内存每 10s **+79–112 MiB**；根因是前端重复 `open_directory`（8s 内 5 次）、home 自动索引、10k 列表无虚拟化。
- 补丁（只在 `G:/Coding/src/ffe-bakeoff`，**未改 `vendor/FileExplorer`、未改产品**）：
  1. `src/layouts/MainLayout.jsx`：`ENABLE_HOME_AUTO_INDEX = false`。
  2. `src/providers/FileSystemProvider.jsx`：三个 ref 守卫，初始化/同路径加载/hidden-files effect 不再重复 reload。
  3. `src/components/explorer/FileList.jsx`：200 项以上行窗口化（overscan 4、rAF 滚动、grid/list/details 共用、全局 index 保持）。
  4. `src-tauri/Cargo.toml`：`ssh2` 去掉 `vendored-openssl`，改用 Windows WinCNG（保留 SFTP）。
- 补丁后复测（同一 10k 目录）：7 进程；私有内存 **settled 224.5 MB / steady 214.9 MB / idle 216.1 MB**；15–45s CPU **~3.0% 单核**；105–135s **~0.1%**；30s idle **1.667%**（偶发 WebView2 housekeeping 尖峰）；`IsHungAppWindow=false`；DOM 只渲染 ~70–100 项（scrollHeight 184,341px）。
- 结论：**资源达标**（低于 Explorer 478MB），但**仍然是 WebView2 + JS GC**，UI 用户不喜欢，且 7 个进程、WebView2 用户数据默认写 C 盘。不建议仅因资源淘汰，也不建议直接当最终方案。
- 产物：`G:/Coding/tmp/ffe-target/release/src-tauri.exe`（16,140,288 bytes）；截图 `docs/screenshots/ffe-ui-contact.png`。构建命令（注意 C 盘空间）：
  ```bash
  CARGO_TARGET_DIR=G:/Coding/tmp/ffe-target TMP=TEMP=G:/Coding/tmp \
  CARGO_HOME=G:/Coding/rust/.cargo CARGO_NET_OFFLINE=true \
  npx tauri build --no-bundle
  ```

**Files（C#/.NET + WinUI 3）—— 已排除**

- 构建过 4.3.3.0（`Files.exe` 587,776 bytes），运行时因缺 MSIX 包身份失败（`0x80073D54` at `Program.cs:54`），`Add-AppxPackage -Register` 会写 HKCU 包注册/开始菜单，**未获授权、未执行**。
- 用户明确「C Sharp 有 GC 不考虑」；残留已删，`.NET` 不再需要。

#### Rust 候选（**均未安装/构建/运行**，性能数字为作者自报）

| 项目 | 栈 | 许可 | 状态 | 结论 |
|---|---|---|---|---|
| **rustyfiles** `gelenmedya/rustyfiles` | Rust + GPUI（Windows fork），无 WebView/GC | MIT | 2026-11-07 创建，v0.9.0（11-18），583 commits，3 contributors，41 open issues，380 stars；Win11 x64 only | **首选验证对象**。功能最全（标签/双栏/拖放/完整右键/预览/NTFS USN 索引/自有复制引擎），UI 现代深色玻璃。自报 10k 39MB/286ms、100k 281ms、帧成本 median 2.1ms——**非独立测量**。风险：太新、AI 辅助、内置 Dock/桌面/shellguard/Ferry 与 Winova 重叠，接入必须剥离 |
| **Atlas** `neondeex/atlas-filemanager` | Rust + GPUI，无 WebView/GC | AGPL-3.0-or-later（与 Winova 兼容） | 2026-11-04 创建，v0.1.5，141 commits，1 contributor，17 open issues，alpha | 第二选择。UI 最现代、功能全（五种视图/分屏/预览/压缩包/云盘），但 alpha、无性能数据、WinFsp/商业 Premium 分层 |
| **MTT File Manager** | Rust + egui/eframe，无 WebView/GC | Apache-2.0（捆绑 GPL/LGPL 组件） | 2025-12 起，1970 commits，v0.2.12，57.4MB setup，后台管理员搜索服务 | 功能最全/时间线最久，但 UI 工具化、体积大、`rust-version="1.99"` 构建风险；兜底 |
| **EdenExplorer** | Rust + egui | MIT | v1.4.0，28.8MB portable，9 contributors | 轻、易改，UI 朴素；fallback |
| **rust-explorer** `jefanko/rust-explorer` | Rust + 纯 Win32 | MIT | v0.1.0，5.8MB exe，0 stars | 只能当 **MIT 代码 donor**（文件模型/索引/作业）；无拖放、无图片预览、无双栏、UI 是 Explorer 克隆 |
| **ZSDesk** | Rust + Win32/D2D + 外部 DLL | MIT + MinHook | v0.3.18 | **禁止引入**：仓库自带 MinHook 注入/路由 + Everything/Listary，撞红线 2/9 |
| Tauri 系（Xplorer/Coxswain GUI 等） | Rust + WebView | — | — | **排除**（WebView2/JS GC） |
| COSMIC Files / Nemo / Thunar | Rust/C + Linux 工具包 | — | — | Linux only，不能直接用 |
| Yazi | Rust TUI | MIT | 成熟 | 只能当伴随工具，不是 Explorer 替代 |

#### 推荐路径（**需要用户批准后才开工**）

- **路径 A（首选）**：rustyfiles portable bake-off（1 天）+ 通过后 1–2 周剥离/品牌/测试。测 10k/100k 目录、空闲 30s CPU/内存、滚动、右键、预览、拖放、复制、搜索；**再经用户批准**停 Explorer 复测。然后由 Winova Dock/Win+E 启动，关闭其 Dock/桌面/shellguard/Ferry，注册为默认文件管理器。
- **路径 B**：Atlas（AGPL 兼容，UI 最好，但 alpha）。
- **路径 C（保底自研）**：Winova D2D/DirectComposition + `rust-explorer` 的 MIT 文件层；4–8 周 MVP、2–4 月 Explorer 对齐（量级估算）。
- **路径 D**：MTT 兜底（体积/UI/构建风险）。
- **不要**：Files（C#/GC）、ZSDesk（注入）、纯 Tauri 系（GC）、Yazi 当主管理器。

> 用户尚未说「现在跑 rustyfiles」。下一步要先问。

### 5.14 桌面图标层（**已实现**，2026-11-20/21；本文下面那段"未开工"已过时，保留作需求清单）

**实际状态**

- 自绘层 `apps/dock/src/desktop.rs`：D2D + WinRT Composition，窗口类 `WinovaDesktop`。
- 样式：`NOREDIRECTIONBITMAP | TOOLWINDOW | NOACTIVATE | LAYERED | TRANSPARENT` +
  `SetLayeredWindowAttributes(alpha=255)`。`LAYERED|TRANSPARENT` 是跨进程鼠标穿透的关键
  （只靠 `HTTRANSPARENT` 只对同线程有效），这是 WPE 壁纸能继续接收鼠标的原因。
- 输入改成 16ms 轮询（`GetCursorPos` + `GetAsyncKeyState`），因为窗口已经收不到鼠标消息。
  单击/双击/右键/拖拽/框选/重命名全部自己判定；命中前用 `WindowFromPoint` 确认光标在
  `Progman`/`WorkerW`/`WPEDesktopDX11Window` 上，避免在别的应用上误选。
- 右键：`IContextMenu` 数据层走 vendored `crates/win-context-menu`；菜单本身仍是系统菜单
  （`TrackPopupMenuEx`）。窗口没有前台资格，菜单靠 `EndMenu()` 由轮询关闭。
- **坑（2026-11-21）**：图标整片消失，要 Alt+Tab 才回来。
  触发点已实锤：**Progman 成为前台窗口的那一刻**（关闭最后一个窗口 / 点桌面）。
  消失时 `IsWindowVisible=true`、`CLOAKED=0`、Z 序正确 → DWM 丢掉了 layered 窗口的 surface。
  恢复手段实测：`SetRoot(&root)` **无效**；`SetLayeredWindowAttributes(hwnd,0,255,LWA_ALPHA)`
  （同值重设）**立即恢复**。DWM 在切换后约 150~250ms 才真正丢弃，所以重挂要延后多次。
  恢复需要**三个动作一起**：`SetRoot` + `ShowWindow` + `SetWindowPos(anchor, hwnd)` + 重设 alpha
  （单独 `SetRoot` 无效；单独重设 alpha 时灵时不灵；重新插回 Z 序才可靠）。
  实现见 `Desktop::reassert()` / `settle_reassert()` / `REASSERT_*`：前台变化后首次 16ms，
  之后每 **32ms** 补一次、持续 600ms。实测点击图标 / 应用切桌面，+20~600ms 图标亮度稳定（无空白帧）。
  另：`TIMER_CARET` 曾与 `TIMER_INPUT` 同为 98（重命名会把 16ms 轮询顶成 530ms），已改 99。
  **未根治**：`WS_EX_LAYERED` + `WS_EX_NOREDIRECTIONBITMAP` 同时用是未定义组合，这才是根源。
- 键盘（F2/Delete/Ctrl+A）目前仍缺：窗口没有焦点。待办。

用户要求的完整清单：

- 显示桌面图标（此电脑/回收站/用户目录/文件夹快捷方式等）。
- 双击打开；拖放（桌面 ↔ 文件管理器）；右键菜单（新建文件夹/重命名/删除/属性/显示设置等）。
- 重命名、删除（回收站）、新建文件夹。
- Win+D 语义的显示桌面；**菜单栏最右侧按钮**。
- 与 WPE 壁纸共存：图标层必须在壁纸之上、应用窗口之下；不能挡住 WPE 渲染。

技术选项（未选）：

1. **自绘 D2D 图标窗口**（挂在 `Progman` 下或作为独立 topmost-bottom 窗口）：视觉可控、和 Winova 统一；需要自己做命中、拖放、Shell 右键（`IContextMenu`）、图标缓存、缩略图。
2. **`SHELLDLL_DefView` + `SysListView32`**：能复用系统桌面行为，但属于未文档化 shell 内部协议，样式难统一，且 WPE 只需要它「可选」存在（可空）。**和用户「好看」的目标冲突，倾向不用。**
3. 混合：自绘图标 + `IContextMenu`/`IFileOperation` 复用系统 Shell 行为（推荐方向，未实现）。

**没有任何代码、没有设计稿、没有验证。**

### 5.15 外壳性能实测与超级搜索的打开/按键延迟（2026-12-05）

#### 内存实测（私有工作集，开机 25 分钟，12 核 / 23.9GB）

| 进程 | 私有工作集 | 备注 |
|---|---|---|
| `wallpaper64` (WPE) | 276.3 MB | 非外壳，谁机器上都一样，**不计入本项目的账** |
| `TextInputHost` | 82.9 MB | 输入法候选宿主，杀了候选框就没了 |
| `dwm` | 67.0 MB | 合成器，任何 shell 都在它之上 |
| `StartMenuExperienceHost` | 54.1 MB | **残留**：系统开始菜单，AGENTS §2.1 已放弃 |
| `ShellAppRuntime` | 50.3 MB | **残留**：父进程是 `winova.exe`，被 `shell:AppsFolder` 枚举拉起 |
| `SearchHost` | 47.1 MB | **残留**：系统搜索，已有自研 |
| `winova-index` | 28.4 MB | 常驻索引服务（实测曾在重扫时涨到 155 MB） |
| `ShellExperienceHost` | 21.1 MB | **残留**：Win+V / 音量飞出 |
| `TabTip` | 15.0 MB | 触摸键盘 |
| **`winova` 主进程** | **13.1 MB** | 32.7 MB 工作集 / 65 线程 / 915 句柄 |
| `winova` ×2 guard | 各 ~1.5 MB | |

- **winova 全家 ≈ 45 MB**；Windows 残留外壳 **187.6 MB**；explorer 方案经验值 55–70 MB。
- 结论：**只砍掉了 explorer 那 60 MB，它带的整个家族还活着**，且多了一个 28 MB 索引进程。
- CPU：空闲 9–12%（12 核），`winova` **0.23%**，`winova-index` 0，`wallpaper64` **7.5%**，`dwm` 5–26% 波动。CPU 不在 winova 身上。
- 用户决定：A 类（前五项）**全杀**，不做逐项开关，给一本只读的"能力账单"；`TextInputHost` 待实测；WPE 不计账。

#### 搜索面板延迟：三刀 + 一次预热

原因不在按键路径，在 `show()` 里同步做了三件慢事（`installed_apps`、`search::open_windows`、`index_client::status`），其中 `open_windows` 会对每个窗口做 30 ms 上限的跨进程标题查询（`SendMessageTimeoutW` + `SMTO_ABORTIFHUNG`），Electron 窗口多的时候就是 N×30 ms 全在 UI 线程上。

改法（`apps/dock/src/search_panel.rs`）：

1. **`open_windows` 挪到 worker**：`WINDOW_SNAPSHOT: Mutex<Option<Arc<Vec<OpenWindow>>>>`，`refresh_windows(hwnd)` 后台枚举，仅在列表真的变了才 `PostMessage(WM_APP+42)`。打开面板只 `Arc::clone`。
2. **应用目录挪到 worker**：`APP_SNAPSHOT` + `WM_APP+43`；`apps::apps_version()`（`crates/muelle-shell/src/apps.rs` 新增 `VERSION`）用来判断别处（启动台装/卸应用）是否重扫过，避免每次打开都重读。
3. **索引状态挪到 worker**：`INDEX_READY` + `WM_APP+44`，`PROBING` 保证同时只有一个探测；`request_files` 不再同步等管道，拿到答复后由 `WM_APP_INDEX` 重发查询。
4. **启动预热 `Panel::prime()`**：建面板时在隐藏状态跑「空态 + 单字母 + 空态」三次 `rebuild`，把 D2D 字形和行图标缓存先建好。图标改走 `IconCache::default().get()`（磁盘缓存 <1 ms），不再用 `icons::load_icon`（shell 调用 10–250 ms）。

实测（`WINOVA_SEARCH_PROBE=show`，日志前缀 `[search]`）：

| 指标 | 改前 | 改后 |
|---|---|---|
| 首次打开 | 147.9 ms（build 72.5 / raise 74.5） | **40.0 ms**（build 2.5 / raise 37.1） |
| 第二次打开 | 8.5 ms | ~8 ms |
| 首轮 5 键 `w-i-n-o-v` | 184 / 109 / 17 / 147 / 17 ms | **18 / 12 / 8 / 14 / 2.6 ms** |
| 每键稳态 | — | 2–18 ms（`rebuild` 的 gather <0.5 ms，rows 5–15 ms） |

**残留**：`draw_rows` 偶发一次 138 ms，是某个应用图标首次 miss 磁盘缓存走 shell 的代价；它由 `WM_APP_*` 触发的 rebuild 承担，不落在按键计时里，但同线程会挡输入。彻底消除要接 `assets::Visuals` 异步图标，**未做**。

探针：`G:/Coding/tmp/searchprobe.py`（`reopen` / `open` / `close` / `type=<词>`，只 `PostMessageW`，不模拟输入）。

### 5.16 右键菜单时的 Dock 跳变、索引压缩峰值与还页（2026-12-05 晚）

#### 1) Dock 右键：从「裁一帧」到「不裁也不跳」

`on_right_click`（`apps/dock/src/app.rs`）原来在弹出菜单前做三件事：`hovered = None`、`hovering = false`、并 `place_windows()` + `render()`。链路是错的：

- `place_windows()` 按 `hovering` 重算区域，`hovering = false` ⇒ `fit_hit_region` 的 `above` 归零 ⇒ 窗口区域立刻收到 `bar.top`；
- 同一帧 `render()` 仍用 `self.amount.value`（放大弹簧还在 1.0）画图标 ⇒ **抬起的图标被切掉头部**（用户报的「裁一下」）；
- 之后 16 ms 的 `sample_hover()` 见指针仍在条上，把 `hovering` 与 `target` 重新置 1 ⇒ 又弹回放大。

第一版修法（把弹簧 `value/velocity/target` 一并清零）只是把「裁一帧」换成「缩一帧再弹回」，被用户当场否决。

**现在的做法**：菜单打开时**只设 `menu_hush = true`**，其余状态一个不动。

- 新增字段 `menu_hush: bool`（`App`，初值 `false`）；`render()` 里 `hovered` 过滤改为 `.filter(|_| self.preview.is_none() && !self.menu_hush)` —— `hovered` 在 `scene` 里**只**决定标签显隐（`scene.rs:481`），不影响放大与高亮，所以隐藏标签不会改变画面其余部分；
- 不再 `place_windows()`：区域由 `hovering`/`amount`/`drag` 决定，三者都没变，区域自然不会变，也就没有「画的」和「允许画的」不一致；
- `after_menu()`（菜单关闭，`MENU_CHOICE` 无论有命令还是 `0` 都会走）开头清 `menu_hush`；指针仍在条上（`over`）时补一次 `render()`，否则标签要等下一次移动才回来。

**判据**：探针 `G:/Coding/tmp/dockregion.py`（右键发给 **input** 窗口 `0x2003E0`，不是带 region 的 visual `0x1A0254`；旧脚本发错窗口所以一直没复现）实测 `region=(197,175,1193,288)` 在右键后 50/100/150/200/250/300 ms **六次采样完全一致**，菜单窗口 `WinovaMenu` 正常弹出，`WM_KEYDOWN VK_ESCAPE` 可关闭。放大态下的视觉跳变探针伪造不了（`on_mouse_move` 读 `GetCursorPos`，模拟光标是红线），**待真人右键确认**。

#### 2) 索引压缩：44 MB 的临时表被换掉

`Catalog::seal()`（`crates/muelle-index/src/catalog.rs`）原来是 `pairs: Vec<(u64, u32)>` —— 每条记录 16 字节（含对齐），278 万条 ≈ **44.5 MB**，而这两半本来就在手里：key 在 `keys_by_index`，新索引在 `remap`。改成 `order: Vec<u32>`（旧索引）按 `(keys_by_index[old], remap[old])` 排序，再据此填 `keys`/`indices`，临时量 44.5 → **11.1 MB**，净省 33 MB 峰值；`keys_by_index` 填完立即 `drop`，不再与 `keys` 同时活着。排序键与原来的 `pairs.sort_unstable()` 等价（先 key 后新索引）。71 个单测通过（`cargo test -p muelle-index` 70 + `winova-index` 2）。

#### 3) 还页：峰值后不再等十五分钟

`Service::snapshot()` 写完快照、`drop(catalog)` 之后调 `release_pages()`：`SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)`（`-1/-1` 的官方语义 = 尽量 trim）。压缩把目录变成堆数组（278 万条 ≈ 176 MB），之后没有任何东西会把这些页交回去 —— 实测是以 ~2.4 MB/分 线性衰减，十五分钟才回到 30 MB。现在压缩一结束就落到 standby，数组仍在，首次查询软缺页换回。每个快照一次，不挂定时器。

**部署限制**：`winova-index.exe` 正被 **Session 0 / SYSTEM** 下的服务进程占用，`cargo build -p winova-index --release` 报 `os error 5`（拒绝访问），`taskkill` 也被拒。改动**已编译、已过测试，但未落盘到运行中的服务**；要生效必须重启索引服务（需提权，会弹 UAC），或等下次开机。

> 2026-12-05 20:10 已通过 `G:/Coding/tmp/deploy-index.bat`（提权 `schtasks /end` → 重编 → `/run`）落盘：exe 11-28 478720 → **12-05 20:08 525824**，服务 pid 17568 冷启后私有内存 **1.4–1.5 MB**（映射态），旧服务稳态 27–32 MB。

---

### 5.17 开机 dock 变灰的真正判据：`wait_for_backdrop` 的等待条件（2026-12-05 20:20–20:40）

用户重启后报「dock 还是不透明的」。`glass.log` 一次启动就写清楚：

```
host_creado=true                       ← 注意：没有 runtime_desktop_liberado
probe max=0 waited=4271ms claimed=false own=true
...
probe max=0 waited=8026ms claimed=false own=true
desktop_painted=false waited=8026ms
host_backdrop=Ok(())                   ← 8 秒到点，不管有没有壁纸就建窗
```

**真因不是 `ShellAppRuntime` 抢 `Progman`，也不是等得太短——是判据本身错了两次。**

1. **backdrop 在窗口创建时采样一次**，之后活窗口重设无效（§3 那条铁律仍然成立）。所以「建窗那一瞬桌面有没有画」决定这一整个会话是透明还是 `(110,110,111)`。
2. 老判据 `brightest > 8` 只看**一帧**。实测被两种假信号骗过：
   - **旧外壳正在消失的窗口**：杀上一份 shell 后第一个 tick 读到 `max=47`，据此建窗，backdrop 仍是黑 —— 那些像素在 DWM 采样前已经消失。
   - **屏幕黑但进程在等**：今天这次开机 8 秒里 `max=0`，判定"没就绪"是对的，但 8 秒到点照样建窗，于是永久灰。

**现在的等待条件**（`apps/dock/src/app.rs::wait_for_backdrop`）：

| 条件 | 含义 |
|---|---|
| `claimed` | `DesktopHost::is_claimed()` —— WPE 的 `WPEVideoWallpaper`/`WPEDesktopDX11Window` 已挂到我们的 `WorkerW` 下。精确信号，立即放行。 |
| `streak >= 10` | 屏幕中部 320×180 **连续 10 帧**（约 1 秒）非黑。排除"正在消失的窗口"那一两帧。 |
| `engine_absent` | 等了 5 秒且 `wpe_running()` 为假 ⇒ 这台机器不跑 Wallpaper Engine，别空等。 |
| `LIMIT` | 20 秒硬上限，到点无条件建窗（此时桌面本来就没画，灰是桌面黑的必然结果，不是 bug）。 |

`wpe_running()`（`crates/muelle-shell/src/desktop_host.rs`）查 `wallpaper64.exe` / `wallpaper32.exe`（复用 `shell_startup::process_running`）。

**实测**（`glass.log`，重启 dock 三次）：

| 场景 | 结果 |
|---|---|
| 壁纸已挂、重启 dock | `waited=951ms claimed=false by=steady` → dock **透明** `(221,218,218)` |
| 屏幕黑 + WPE 未挂 | `waited=20030ms by=timeout` → 灰（桌面当时确实黑） |
| 建窗后 WPE 才挂上 | dock 仍透明 —— 说明采样时刻屏幕已有静态壁纸，WPE 后到的挂载不影响已建窗口 |

**WPE 冷启动实测挂载耗时**：直接启动 `G:\SteamLibrary\steamapps\common\wallpaper_engine\wallpaper64.exe`，到 `WPEVideoWallpaper` 出现在 `Progman` 下为 **5.73 秒**（`G:/Coding/tmp/wpestart.py`）。开机时引擎还要先被自己的 Run 键拉起，所以 8 秒上限不够。

**「两个 Progman」不是真因（重要，别再按这个方向修）**：本机曾同时存在 `0x605e6`（winova，带 `WorkerW` + `WPEVideoWallpaper`）与 `0x9019a`（`ShellAppRuntime`，空壳，`1920×1080` visible），而 dock **完全透明**。`foreign_progmans()` 只写 `progman_ajeno=N` 日志用于诊断，**不杀进程**——runtime 会重建，杀掉只会变成每秒一次的循环。

**踩过的坑**：为了测挂载耗时连杀两次 `wallpaper64.exe`，WPE 判定"异常关闭"并弹「安全启动」框（`WPEUI` 类，自绘 CEF，`BM_CLICK` 点不到），壁纸不恢复，必须人工点「确认」。**以后不要用 `taskkill` 折腾 WPE。**

---

## 6. 本轮改动清单（2026-11-18 晚 ~ 11-19）

> 产品代码时间线：**2026-11-18 23:35**（Dock/菜单栏/HUD 那一批）→ **2026-11-19 13:03**（§6.1b 三个 bug，release 已重建并在跑）。11-19 上午的产出仍在 `spikes/`、`G:/Coding/` 和 `docs/`。

### 6.1 产品代码（2026-11-18 晚）

| 文件 | 改了什么 |
|---|---|
| `apps/dock/src/media.rs` | `Track.art` token；`Watch::artwork`；`artwork_bytes`（WinRT→IStream→Vec<u8>）；**`read_metadata` 先发布文字、`apply_artwork` 后解码封面，切歌后 2s settle 窗口重读**；**命令转发只认 `target == generation`**；`dump_now_playing` / `transport_round_trip` / `switching_track_publishes_text_before_the_cover` 探针 |
| `apps/dock/src/hud.rs` | 媒体行重做（44px 真实封面、13/11.5pt、26px 传输槽）；`art_tile/art_note/art_image/art_token`；**`media_top()` + `media_control_at()` 修传输按钮命中**；混音器拖动/静音/滚动修复 +「还有 N 个」提示；`dismiss()` / `visible()`；`MEDIA_TILE` 常量 |
| `apps/dock/src/menubar.rs` | **删除音乐岛/播放面板**（`Island` 只剩 `Usage`，`trigger_layout` → `usage_trigger`）；托盘图标绘制 + `Action::Tray` + `tray_at/tray_icon/set_tray/hwnd`；`TRAY_CHANGED (WM_APP+29)`；右键消息；**托盘溢出层**（`Action::TrayOverflow`、`tray_layout`、`tray_panel_grid`、`draw_tray_panel`、`TrayHit`、面板命中/关闭路径） |
| `apps/dock/src/hotkeys.rs` | Esc 关 HUD（不吞键） |
| `apps/dock/src/app.rs` | `tray` / `tray_watch` 字段；`sync_tray()`；`menu_bar_tray_changed` / `menu_bar_right_clicked`；**托盘点击在 `menu_bar_clicked`/`menu_bar_right_clicked` 的同一借用里转发**（不再嵌套 `with_app`）；Explorer 回来时退让（还原任务栏、注销 AppBar、隐藏 Dock/菜单栏）；删除 `menu_bar_show_music` / `menu_bar_media_changed` |
| `apps/dock/src/window_frame.rs` | **新**：`apply(hwnd, dark, round)`，三个 DWM 属性（深色提示、无边框、圆角） |
| `apps/dock/src/guard.rs` | `restore_shell()`：仅 `is_ours` 时还原注册表 + 启动 explorer |
| `apps/dock/src/main.rs` | `--install-shell` / `--restore-shell` |
| `crates/muelle-shell/src/images.rs` | **新**：WIC 解码（内存 → 预乘 BGRA，最长边 128）+ `square()` |
| `crates/muelle-shell/src/tray.rs` | **新**：托盘宿主（协议解析、图标提取、点击转发、TaskbarCreated、消失监听） |
| `crates/muelle-shell/src/shell_startup.rs` | **新**：Winlogon Shell 安装/还原/备份/检测（子代理起草，主代理修了路径解析 bug 并复验） |
| `crates/muelle-shell/src/icons.rs` | `from_pixels`（复用 alpha 修复/预乘/裁边） |
| `crates/muelle-shell/src/displays.rs` | **新（P0）**：多显示器枚举/查询/纯函数规划 + 10 单测；**未接入** |
| `crates/muelle-shell/src/lib.rs` | `images` / `tray` / `shell_startup` / `displays` 模块 |
| `crates/muelle-shell/Cargo.toml` | `serde`/`serde_json`、`Win32_Graphics_Imaging`、`Win32_System_DataExchange`、`Win32_System_LibraryLoader`、`Win32_System_Diagnostics_ToolHelp`、`Win32_UI_Accessibility` |
| `apps/dock/Cargo.toml` | `Storage_Streams` |
| `apps/dock/src/strings.rs` | `mixer_more`（「还有 N 个」，ES/EN/ZH） |
| `scripts/fake-audio.ps1` | **新**：造 6 个假音频会话（复制 `powershell.exe` + 静音 WAV），只杀 `fake[A-F].exe` |
| `scripts/hud-shot.py` | **新**：向指定窗口发消息 + 截 HUD 区域（不碰鼠标） |
| `docs/THIRD-PARTY.md` | Cairo Desktop 参考条目（托盘协议） |

### 6.1b 2026-11-19 13:00 三个实机 bug 修复（产品代码，已构建并复验）

用户报的三条（截图见对话）：Q1 genie 动画结束后「另一个窗口顶上来」；Q2 每次切歌音量 UI 就弹一次；Q3 dock 附近出现一串奇怪的透明框。

| 文件 | 改了什么 |
|---|---|
| `apps/dock/src/app.rs` | 新增 `preview_hushed: Option<usize>`：点击某个图标后，**该图标的多窗口预览在指针离开它之前不再弹出**；`on_click` 先 `close_preview()`；`preview_target` 在**有 genie 飞行中**直接返回 `None`；`start_flights` 先关预览 |
| `apps/dock/src/app.rs` | 新增 `previewable_windows()`（module 级纯函数）：预览只取**未最小化**的窗口；面板只在该 app 有 **≥2 个可见窗口**时才出现（`preview_target` / `preview_tick` 都用它） |
| `apps/dock/src/app.rs` | `sync` 里预览失效判定从「全部窗口」改成「可见窗口」：任一窗口最小化（DWM 没有它的画面）→ 关面板，不留下空卡片 |
| `apps/dock/src/hud.rs` | `media_changed` **不再调用 `show()`**：切歌只刷新卡片内容，绝不把卡片召唤出来；只有音量变化（和点菜单栏喇叭）才显示 |

**根因**：Q2 是 `media_changed` 里 `if changed { self.show()?; }`——SMTC 每次换曲都会把音量卡片弹出来一次。Q1/Q3 是 dock 的多窗口预览面板（`MultiWindowView`，顶层 `WS_EX_TOPMOST` 圆角卡片）：点完图标指针仍停在图标上，420ms 驻留后面板带着窗口缩略图弹到刚打开/还原的窗口之上；最小化的窗口 DWM 没有画面，于是只剩一张**空卡片**（透明框）。**结论：Q1 机制已确认并修；Q2 已实机复验；Q3 的同源问题（空卡片）已修，但用户截图为 65% 缩放 JPEG，无法 100% 断言那几帧就是预览卡片——若仍出现需要原图。**

**验证（新二进制 pid 25012，StartTime 13:03:41）**：
- `cargo check -p winova` 零 warning；`cargo test -p winova` **48 passed / 0 failed / 7 ignored**（新增 2 个 `preview_tests`）。
- 脚本 `G:/Coding/tmp/verify-q2.py`：向 `WinovaHud` 连发 3 次 `0x8034`（MEDIA_CHANGED），HUD 区域亮度 **40.02 → 40.02（不上屏）**；再发 `0x8033`（STATUS_CHANGED）→ **208.44（上屏）**；等 4.5s 自动隐藏后再发 `0x8034` → 仍 40.02。
- **未验证**：真实点图标后的预览抑制（需要真实鼠标点击；本轮没有模拟点击）、genie 期间的预览抑制、多窗口 app 的卡片视觉。

### 6.1c 文件管理器：GUI 框架与视觉方向定案（2026-11-19 下午，用户拍板）

- **框架定了：Slint**（用户 13:53 原话「我确定选 Slint」）。未定的仍是「文件操作后端」——FFE 后端抽 crate vs 自研，**用户还没点头**。
- **视觉方向**：用户要求「Atlas 的风格 + rustyfiles 的布局」。设计稿已出三张；用户已批准，Slint 版文件管理器**已做成真程序**（独立进程，未接入 Winova）。**那个项目的完整交接见 `G:/Coding/slint-fileman/HANDOFF.md`**：
  - `G:/Coding/design/mockup/01-list.png`（列表）、`02-grid.png`（网格）、`03-preview.png`（预览检查器）
  - 源文件：`G:/Coding/design/mockup/{list,grid,preview}.html` + `fileman.css`（共用 CSS，2× 渲染）
  - 规范：`G:/Coding/design/README.md`（token / 字号 / 尺寸 / 交互 / Slint 落地要点 / 未定项）
- **融合原则（一句话）**：文件类型 = 「实心文档形状 + 类型色」，列表里 30px、网格里 70px，同一枚图标缩放；界面本身永远黑白灰，彩色只给内容。
- **Slint 工具链（装在 G 盘，用户指定）**：
  - Rust 1.98.1（`G:/Coding/rust/.cargo`），Slint 实际解析到 **1.19.0**（Cargo.toml 写 `1.18` 是 caret 范围）。
  - 自检工程 `G:/Coding/slint-fileman`（`cargo build` 通过，2m01s；GUI 窗口实测中文渲染正常，截图 `04-slint-selfcheck.png`）。
  - `slint-viewer 1.19.0` → `G:/Coding/slint-tools/bin/slint-viewer.exe`（39,072,768 bytes，18:30 装好，`--version` 已验证）。
  - **坑**：`cargo install` 的临时构建目录默认落在 C 盘 `TEMP`；必须 `TMP=`/`TEMP=` 指到 G，并 `CARGO_TARGET_DIR` 复用工程 target，否则一是吃 C 盘 3G、二是重复编译 2G。
  - **磁盘现状**：G 只剩 **6.9G**（946/954G），`slint-fileman/target` 占 **3.8G**（debug+release）。清 debug 可回收约 2.3G，**未清，等用户说**。

### 6.1d 2026-11-19 晚：白框根因、审查修复、桌面接管跑通（工作日志，不是交接）

#### 状态
- `cargo test -p winova`：**81 passed / 0 failed / 7 ignored**；`cargo test -p muelle-shell`：**51 passed / 4 ignored**。
- release 已重建并常驻运行（菜单栏 + Dock；Explorer 正常，接管开关默认关闭）。
- 文件管理器见 `G:/Coding/slint-fileman/HANDOFF.md`（M6 完成）。

#### 1) “奇怪的透明框”真正根因（两条叠加）
1. **Dock 输入窗口**（第二个 `WinovaWindow`）在悬停时放大到整个 hover 区域，会把默认白色表面画出来（窗口是 `WS_EX_NOREDIRECTIONBITMAP` 且没有 DComp 内容）。修法：给它一个**空的 DirectComposition 目标**（`CreateDesktopWindowTarget(input)` + 空 ContainerVisual），不画任何东西但正常接收鼠标。
   - 曾错误地用 `WS_EX_LAYERED + alpha 0`：该组合会**点击穿透**，Dock 悬停失效，已回退。
2. **Dock 视觉窗口**（`WinovaWindow`，1523×288）远大于 Dock 条（约 1116×87），`DWMWA_USE_HOSTBACKDROPBRUSH` 把整个未覆盖区域填成磨砂雾；`window_frame` 的 DWM 圆角/边框又给整块窗口描了边。修法：Dock 不再使用 host backdrop（`SceneInput.backdrop=false`，只保留半透明 tint），且两个 Dock 窗口都不再应用 DWM 圆角/边框。
- 验证：`PostMessage(WM_MOUSEMOVE)` 复现悬停；隐藏 Dock 视觉窗口后同一块“奶白区域”仍存在 → 那是壁纸本身；修复后悬停无白框、无外层描边。
- 说明：菜单栏 / HUD / Launchpad 的 backdrop 未动（它们的窗口就是面板本身）。

#### 2) 8 个托盘/HUD 审查问题 + 显示桌面 + Win+D/E（已实现）
- 8 条全部修完并有单测：#1 托盘可用宽度扣除状态项、#2 `tray_at` 增加 y 上界、#3 菜单栏重建后重绑 watcher/宿主、#4 HUD 跟随系统明暗/透明变化重启、#5 pending 消费即清、#6 隐藏时关岛/溢出面板、#7 溢出按钮 slop 统一、#8 命中优先溢出按钮。
- 菜单栏最右侧「显示桌面」细条：第一次最小化所有可见应用窗口并记住集合，再次点击恢复。
- Win+D / Win+E 在低层键盘钩子中拦截：Win+E 启动 `G:/Coding/slint-fileman/target/release/fileman.exe`（不存在则回退 explorer.exe）；按住 Win 期间按 D/E 不再触发 Launchpad。

#### 3) genie 恢复“动画结束后窗口才蹦出来”（终端等慢软件）
- 真窗恢复时机从“动画结束”提前到 **82%**（`RESTORE_LEAD`），慢软件在动画收尾前就画好；待用户用真实鼠标验证。

#### 4) 桌面接管（WPE 宿主 + 图标层）已跑通，但**默认关闭**
- 开关：环境变量 `WINOVA_TAKEOVER=1`；不设置时行为与之前一致（只隐藏任务栏，不接管桌面）。
- 修掉的三个真 bug：
  1. `announce()` 广播的 `TaskbarCreated` 被**自家托盘窗口**收到，误判为 Explorer 回来 → 刚建好的桌面宿主立刻被拆。修法：`SELF_ANNOUNCE` 计数，自家广播的副本忽略一次。
  2. `DesktopWindowTarget` 用完即丢 → 全部视觉对象 `RO_E_CLOSED`（图标一个都不画）。修法：目标存进 `Desktop` 状态。
  3. Z 序方向错误：`SetWindowPos(图标窗, Progman)` 是把图标窗放到 Progman **下面**（被壁纸盖住）。修法：`SetWindowPos(Progman, Some(图标窗))`，让宿主位于图标层之下。
  4. 顺带：桌面枚举 + 图标解码移到**后台线程**（停 Explorer 时 Shell 调用可能阻塞数秒，之前会让 guard 判定 Dock 无响应并杀掉它）。
- 实机证据（2026-11-19 21:0x，`WINOVA_TAKEOVER=1`，停 Explorer）：
  - +1s：`Progman` / `WorkerW` / `WinovaDesktop` / `Shell_TrayWnd` 全部属于 winova。
  - WPE：`WallpaperEngineParent=true`，宿主收到 `0x052C` 1 次；壁纸正常渲染（截图 `G:/Coding/tmp/verify-shell/icons-takeover.png`）。
  - 桌面图标层：13 个桌面项（此电脑/回收站/磁盘/文件夹/文件）带图标和白色标签显示在壁纸之上、应用窗口之下。
  - Dock 全程存活（无 guard 击杀）；恢复流程：杀 Winova → 启动 Explorer → 菜单栏/Dock 重新隐藏任务栏。
- **未验证/待做**：
  - 接管状态下应用托盘图标是否全部重注册（`announce()` 后有图标进菜单栏，未截到）。
  - 从接管“退让”回 Explorer 的自动路径：Explorer 无法在 Winova 持有 `Progman`/`Shell_TrayWnd` 时自建，真实 P3 下 Explorer 不启动，这一路径只在 P3 联调时再测；当前测试一律先杀 Winova 再起 Explorer。
  - 接管下图标双击/右键/重命名/删除/新建文件夹/拖放的实际交互（代码路径与单测已有，鼠标交互未验证）。
- 已知风险：接管路径若中途异常退出，Windows 会同时缺少 Explorer 桌面，需要 `taskkill winova` + `start explorer.exe` 恢复。

### 6.1e 2026-11-20 凌晨：桌面图标常驻、Terminal 例外、输入法回显（最新状态）

#### 实机状态
- `cargo test -p winova` **81 passed / 0 failed / 7 ignored**；`cargo test -p muelle-shell` **51 passed / 4 ignored**。
- release 已重建并常驻：菜单栏 + Dock 可见，Explorer pid 正常，任务栏被 Winova 隐藏。
- **桌面图标现在由 Winova 绘制，即使 Explorer 在跑**：`WinovaDesktop` 可见；Explorer 的 `SHELLDLL_DefView` 里的 `SysListView32` 被隐藏。关闭/崩溃时由 `explorer_icons::show()`（app 退出、guard）恢复原生图标。
- 文件管理器已换成重写版，完整交接见 `G:/Coding/slint-fileman/HANDOFF.md`（含源码事故与恢复、行内改名、删除确认、原版图标）。

#### 1) 桌面图标常驻（叠加在 Explorer 之上）
- 新模块 `crates/muelle-shell/src/explorer_icons.rs`：`hide()/show()`，只操作 `Progman → SHELLDLL_DefView → SysListView32` 的可见性（公开窗口 API）。
- `apps/dock/src/app.rs::sync_desktop_layer` 新逻辑：
  1. `takeover_enabled()`（默认开，`WINOVA_NO_TAKEOVER=1` 关闭）；关闭时停层并 `explorer_icons::show()`。
  2. 若我们有 `desktop_host` 且出现外来 `Progman`（Explorer 回来）：先拆宿主。
  3. 外来 `Progman` 存在 → `desktop::start(&gfx, Some(progman), false)`，窗口置于 Progman 之上，并 `explorer_icons::hide()`。
  4. 完全没有 Progman → 建我们自己的 `Progman/WorkerW`（WPE 宿主），显示后启动图标层。
- `apps/dock/src/desktop.rs` 的 5 秒重示计时器里也会再次 `hide()`，防止 Explorer 刷新后把图标画回来。
- 退出/guard：`main.rs` run_dock 结束、`guard::restore_desktop` 都调用 `explorer_icons::show()`。
- 验证：`WinovaDesktop pid=winova vis=True`、`SysListView32 vis=False`、桌面看到的是我们的图标；WPE 壁纸仍在 Explorer 的 WorkerW 上渲染。

#### 2) Windows Terminal 不参与 genie
- 证据：终端最小化那一帧里，**真窗口仍完整在屏 + 飞行截图副本同时出现**（两个窗口）。原因：Terminal（CASCADIA）不理会 `DWMWA_TRANSITIONS_FORCEDISABLED`，自己做缩小动画，和 genie 叠加。
- 修法：`genie_exempt(hwnd)` 判断类名 `CASCADIA_HOSTING_WINDOW_CLASS`；`show_stand_ins` 与 `start_restore_flight` 跳过这类窗口，改用系统自身最小化/恢复。其它应用继续 genie。
- 相关调参：`RESTORE_LEAD = 0.99`、`HANDOVER_FRAMES = 4`（避免早恢复造成一真一假同屏）。

#### 3) Launchpad / 桌面重命名：英文输入被吞
- 原因：IME 提交后有“80ms 内丢弃所有 WM_CHAR”的保护；英文输入法逐字母提交，全被丢弃。
- 修法：`pending_commit: String`，只丢弃与已提交文本逐字匹配的回显字符；`launchpad.rs` 与 `desktop.rs` 的重命名编辑框都已改。中文输入法行为不变。
- **未验证**：真实键盘英文输入（需要用户手试）。

#### 4) Dock 毛玻璃 / 白框最终形态（别再改回去）
- 输入窗口（第二个 `WinovaWindow`）：`WS_EX_LAYERED + alpha 0` 会造成**点击穿透**，禁止使用。正确做法：给它一个**空的 DirectComposition 目标**（`CreateDesktopWindowTarget(input)` + 空 ContainerVisual），不绘制但正常接收鼠标。
- 视觉窗口：`DWMWA_USE_HOSTBACKDROPBRUSH` + `CreateHostBackdropBrush` 保留（毛玻璃必须在）；`SceneInput.backdrop=true`。
- 两个 Dock 窗口**不再应用 `window_frame`**（DWM 圆角/边框会在超大窗口上变成一圈淡框）。
- 验证：悬停时窗口边缘像素差 0（无白框），Dock 条内部差异明显（磨砂生效）。

#### 5) 其它本轮修复
- 8 个托盘/HUD 审查问题 + 菜单栏「显示桌面」+ Win+D/Win+E（详见 §6.1d）。
- 文件管理器事故与重写不在本文件展开，见其 HANDOFF。
- 已知小问题：重建 fileman.exe 后 Dock 可能打印一次 “el shell no pudo generar el icono de fileman.exe”，下次重启 Dock 即可恢复，不影响运行。

#### 6) 待用户验收 / 待办
- 真实鼠标：行内改名打字、文件管理器拖动、右键菜单、Launchpad 英文输入。
- 桌面接管默认开启后的长时间稳定性（Explorer 重绘图标、WPE 换壁纸、Explorer 重启）。
- P3（`Winlogon\Shell`）仍**没有**真实重启验证；`--install-shell` 必须先得到用户逐项批准。
- USN 增量修复已编译 12 单测，实测需要一次管理员终端跑 `index-probe.exe --volume C`。

### 6.2 实验/文档（2026-11-19，未改产品）

| 路径 | 内容 |
|---|---|
| `spikes/wpe-host/` | WPE 宿主 harness（独立 workspace）：`--selftest`、`--host`、`--visible`、`--seconds`、`--force` |
| `spikes/index-probe/` | MFT/USN 探针（独立 workspace）：`result.json`、`README.md`、5 个解析单测 |
| `G:/Coding/src/ffe-bakeoff/` | FFE 可写副本 + 3 个补丁 + WinCNG 构建修复 |
| `G:/Coding/tmp/wpe-phase1/run.py` | Phase 1 编排脚本（停 Explorer → 起 harness → 截图 → 恢复 Explorer） |
| `docs/screenshots/wpe-phase1-contact.png` | WPE Phase 1 四联图 |
| `docs/screenshots/ffe-ui-contact.png` | FFE 四视图拼图 |
| `docs/screenshots/rust-filemanagers-contact.png` | rustyfiles/Atlas/MTT/EdenExplorer 拼图 |
| `.workbuddy/agent-status/*.md` | 各子任务状态、原始数字、known issues |
| `HANDOFF.md` | 本文 |

---

## 7. 视觉规范（不要重新发明）

- 品牌 Winova（新窗）：倾斜浅色面板 + 青色 Dock 条 + 冰川方块；冰蓝主色 `rgb(0,184,217)`。
- 背景：**一层真实模糊 + 一层纯色**；禁止渐变光雾/扫光/彩色光斑。
- 所有「浮在桌面上的面」必须从 `Theme` 取色（Dock、菜单栏、HUD、Launchpad 一致）。**不要自己写第二套明暗判断。**
- 卡片：不透明（`Theme::card()` alpha=255）、**无 1px 描边**（四角抗锯齿会变成亮白边）、圆角 13。
- 图标：22.5% 圆角；45° 角上的白边来自 straight-alpha 叠在预乘 D2D 上，已在图标管线里预乘修复。
- 媒体占位：深青 `rgb(10,74,84)` + 白色音符；真实封面用 WIC 解码 + 22.5% 圆角遮罩。
- 当前主题配置：`%APPDATA%\Winova\config.json` 里 `glass: "dark"`、`glassOpacity: 55`，所以 HUD/菜单栏现在是深色卡片；**不要按「浅色」去改颜色**。

---

## 8. 数据与配置

| 内容 | 路径 |
|---|---|
| 主配置 | `%APPDATA%\Winova\config.json` |
| Launchpad 文件夹 | `%LOCALAPPDATA%\Winova\launchpad.json`（用户成组时才生成） |
| 图标缓存 | `%LOCALAPPDATA%\Winova\icons\` |
| 任务栏原始设置备份 | `%LOCALAPPDATA%\Winova\taskbar-original` |
| 登录 Shell 备份（P3） | `%LOCALAPPDATA%\Winova\shell-original.json` |
| 自启 | `HKCU\...\Run` |

配置关键字段：`glass`（system/dark/light/solid）、`glassOpacity`、`iconSize`、`magnification/magnifiedSize`、`menuBar`、`menuBarAutoHide`、`autoHide`、`genie`、`aiUsage`、`language`。

---

## 9. 测试与验证手册

### 9.1 硬规矩

- **禁止** `SetCursorPos` / `mouse_event` / `SendInput` 做验证；禁止注入别人进程。
- 交互验证用 `PostMessage` 给**自己的**窗口；截图用 Pillow `ImageGrab`（可以，不碰鼠标）。
- 杀 Explorer、写 Winlogon、装服务、改注册表，全部要**先问用户**（§9.4）。
- 说「通过」必须贴命令和输出；「未验证」单列。

### 9.2 消息钩子（开发用）

| 目标窗口 | 消息 | 作用 |
|---|---|---|
| `WinovaWindow` | `0x8009`（`WM_APP+9`） | 打开 Launchpad |
| `WinovaLaunchpad` | `WM_KEYDOWN VK_ESCAPE(27)` 或 `0x802A`（`WM_APP+42`） | 关闭 Launchpad |
| `WinovaHud` | `0x8033`（`WM_APP+51`） | 读当前音量并显示 HUD（媒体存在时同时显示媒体行） |
| `WinovaHud` | `0x8034`（`WM_APP+52`） | 媒体变更通知（一般由媒体线程发） |
| `WinovaMenuBar` | `WM_LBUTTONDOWN/UP`（坐标打包 `(x&0xFFFF)|(y<<16)`） | 模拟点击（会触发 TrackMouseEvent，指针不在栏上会立刻关面板） |

`scripts/hud-shot.py <类名> <消息> [输出]`：枚举窗口 → 发消息 → 截右上角区域（2×）。

### 9.3 测试命令（2026-11-19 复验）

```bash
cargo test -p winova                       # 46 passed / 7 ignored
cargo test -p muelle-shell                 # 44 passed / 4 ignored

cargo test -p winova dump_now_playing -- --ignored --nocapture        # 打印真实 SMTC 会话/封面
cargo test -p winova transport_round_trip -- --ignored --nocapture    # 暂停→播放→暂停（会短暂控制播放器）
cargo test -p winova switching_track_publishes_text_before_the_cover -- --ignored --nocapture  # 切到下一首，打印文字/封面到达时间
cargo test -p muelle-shell copy_data_adds_and_removes_an_icon -- --ignored   # 托盘协议端到端
cargo test -p muelle-shell switching_to_another_device_takes_effect -- --ignored  # 默认设备真实往返
```

### 9.4 **必须用户确认才能做的真实验证**

#### A. 托盘宿主（杀 Explorer）

1. 先问用户「现在能不能停 explorer 约 1 分钟」。**他如果有正在用的窗口，必须等**。
2. `taskkill //F //IM explorer.exe`（桌面会黑，属正常）。
3. 观察/截图：菜单栏是否出现托盘图标；左键点击图标应用是否有反应；右键是否有菜单。
4. 恢复：`start explorer.exe`（或让 guard/dock 处理）。Explorer 回来时应触发 `TaskbarCreated` → Winova 收掉托盘宿主、还原任务栏、隐藏 Dock（共存退让）。
5. 失败判据：图标不出现 → 看 `tray.rs` 的 `parse`/`IsWindow` 判断、`announce()` 是否发出；点击无反应 → 看版本打包（v4/v3）与 `callback`。
6. **注意**：2026-11-19 WPE Phase 1 证明 Windows 会**自动重启 Explorer**；杀之前要接受这个副作用。

#### B. P3 登录 Shell

1. 先问用户，确认可接受「重启后如果 Winova 没起来，需要手动跑 `--restore-shell` 或进安全模式」。
2. `./target/release/winova.exe --install-shell`，检查备份文件与两个 hive 的值（`reg query`）。
3. 注销/重启一次；观察是否没有 Explorer、Winova 是否起来、Dock/菜单栏/Launchpad/HUD/托盘/桌面是否正常、`Win+D/E/Tab` 行为、休眠唤醒。
4. 回滚：`./target/release/winova.exe --restore-shell`，确认值变回 `explorer.exe`（或原来的值）。
5. **不要**在用户没同意时写 `Winlogon`。

#### C. WPE 宿主（`--host` / 停 Explorer）

1. 先问用户；确认没有未保存工作，接受 Explorer 自动重启/双 shell。
2. 推荐直接运行 `G:/Coding/tmp/wpe-phase1/run.py`（它会自己恢复 Explorer），或手工：
   ```bash
   # 先确认没有 Progman（Explorer 已停），再：
   G:/Coding/tmp/wpe-host-target/release/wpe-host.exe --host --seconds 45 --visible
   ```
3. 判据：t≤2s 出现 `WPEDesktopDX11Window` 子窗口；`WallpaperEngineParent=1`；截图像素与黑屏不同；恢复 Explorer 后 WPE 重新挂载。
4. **不要**在已有 `Progman` 时用 `--force` 硬造第二个，除非明确知道后果。

#### D. rustyfiles / 文件管理器 bake-off

1. 先问用户批准下载/构建/运行。
2. 用 portable zip，**不要**装到 C 盘；测试时把 `LOCALAPPDATA`/临时目录指向 G。
3. 测 10k、100k 目录；记录私有内存、空闲 30s CPU、滚动/右键/预览/拖放/复制/搜索。
4. 停 Explorer 复测**必须**单独批准。

### 9.5 本轮「未验证」清单（下一个模型必须知道）

- **托盘宿主在真实 Explorer 不在时的行为**（图标、点击、右键、溢出面板、Explorer 回来）；托盘点击转发的嵌套借用修复只做了编译/测试，**没有真实图标可点**。
- **P3 的真实 `--install-shell`、重启登录、UAC、Windows 更新重置、guard 拉起 explorer**。
- **WPE 宿主的画面只验证了「有像素变化 + WPE 挂载」，没有验证长时间运行、分辨率变化、WPE 重启、休眠唤醒、全屏应用暂停壁纸**。
- **桌面图标层完全没有**。
- **显示桌面按钮完全没有**。
- **文件管理器没有任何候选被安装/构建/运行**（FFE 除外，且 FFE 已测）；rustyfiles/Atlas/MTT 的性能全是作者自报。
- **多显示器真实视觉**（只有单测；本机单屏）。
- **DWM 外框观感**：深色/圆角已读回确认；`DWMWA_BORDER_COLOR` 读回 `E_INVALIDARG`，边框是否真的被去掉**没有证明**。
- **`announce()` 是否能让已在运行的应用重新注册图标**（代码路径对，未实测）。
- **Esc 的真实按键**（只验证了代码路径）；**genie 还原飞行**没实跑。
- **索引增量（USN）未通**；MFT 全盘只在 C: 上测过一次，没有 D:/E:、没有长时间稳定性、没有 NTFS 权限错误统计。
- **8 个托盘/HUD 审查问题未修**（§5.5.1）。
- **文件管理器在 Explorer 完全退出后的 Shell 右键、缩略图、拖放、默认文件管理器、Open/Save 重定向**均未验证。

---

## 10. 已知坑（按严重度，含历史）

1. **磁盘满**：`os error 112`。构建前 `df -h /g /c`；清理 `target/debug/incremental`；不要删用户文件。**C 盘只剩 3GB，WebView2/FFE 测量前必须重定向用户数据。**
2. **子代理额度**：旧 WorkBuddy 环境传自定义模型 id 会 402；当前 Claude Code 是纯 API 计费，主/子代理同一个模型，**旧限制已作废**。子代理代码仍必须自己编译复验（曾漏 `active` 字段、参数个数不一致）。
3. **`IPolicyConfig` 必须 QI**：拿 `IUnknown` 指针 + `vtable.add(13)` 返回 `0x32`，`>=0` 误判成功 → 设备切换静默失效。
4. **host backdrop 必须在 `CreateDesktopWindowTarget` 之前设置**；`CompositionMaskBrush` 裁不了 backdrop，要用几何裁剪，且卡片长高时同步 `SetSize`。
5. **DWM 缩略图时机**：只在「目标可见 + 源在屏上」时有画面；替身靠 `MINIMIZESTART` 的 10–25ms 窗口。
6. **32/64 位 `NOTIFYICONDATAW` 的 `cbSize` 有歧义**（32 位 V3 = 64 位 V2 = 952）；必须用 `IsWindow` 探指针宽度。
7. **消息编号会撞**：`TRAY_CHANGED` 一开始用了 `WM_APP+26`，和 `EDGE_ENTER` 撞了，导致后面的分支 unreachable；菜单栏消息表见 `menubar.rs` 顶部常量。
8. **菜单栏岛面板在模拟点击后立刻关闭**：点击会 `TrackMouseEvent`，真实指针不在栏上 → `WM_MOUSELEAVE` → `pointer_moved` 关闭。现在只剩 AI 用量岛，没有截图钩子；要截岛就真实移动鼠标或用整屏截图。
9. **`track` 变量名会吃消息常量**：`WM_RBUTTONUP` 未 import 时会被当成新绑定，编译只给 warning（unreachable pattern + unused variable），运行时全匹配。
10. **WinRT 流不是 `Send`**：`IAsyncOperation<IRandomAccessStream...>` 不能跨线程 `complete`；在回调里转 `IStream` 同步读。
11. **`DataReader` 的嵌套 async 不要用**：会在回调线程里阻塞；用 `CreateStreamOverRandomAccessStream` + `Read`。
12. **HUD 颜色/透明度**：必须取 `Theme`；用户明确「会随设置变色，但不透」；四角 1px 白边来自描边。
13. **Launchpad 搜索框**：画出来的控件，必须有 IME + 光标 + `force_foreground`；只画不处理消息 = 点了没反应。
14. **`Set-Content`/`Get-Content` 批量改中文会写坏**：用编辑工具；复核用 Read/Grep，不用 `cut -c`。
15. **Git Bash 调 Windows 命令**：斜杠开关被当路径，用 `//FI` 或 `MSYS_NO_PATHCONV=1`。PowerShell 里的 `$_` 也会被 bash 展开，复杂命令写成 `.ps1` 文件。
16. **默认设备的两个测试会互抢**：`switching_to_another_device_takes_effect` 和 `setting_the_default_to_itself_works` 并行跑时偶尔一败；已用 `static DEFAULT: Mutex<()>` 串行化。新增触摸默认设备的测试也要拿这把锁。
17. **构建崩溃先怀疑沙箱**：无输出 + 非零退出 → 关沙箱重试。
18. **切歌封面不要在发布前解码**：旧 `update_track` 把读元数据、下载/解码封面、发布 Track 串成一个同步步骤，解码期间 UI 一直拿上一首的快照，所以封面明显延迟。现在 `read_metadata` 先发布 `art=0` 的文字，`apply_artwork` 解码后再发一次；**不要把两阶段合回去**，HUD 靠 `art == 0` 立刻清掉旧图。
19. **HUD 媒体行的 y 不能手算**：必须用 `mixer_top() + mixer_height()`（`hud::media_top()`）；混音器一出现媒体行就下移，按 `BASE_HEIGHT` 估算会让三个按钮全部点不中。
20. **PostMessage 鼠标坐标在 `lParam`**：`PostMessageW(hwnd, msg, wParam=0, lParam=MAKELPARAM(x,y))`。参数写反会变成点 `(0,0)`，表现为“点播放却把音量静音”。
21. **托盘溢出面板的命中顺序**：`tray_at` 必须**先查面板**再查可见图标；`set_tray` 必须关面板并 bump `tray_revision`（否则图标被移除后面板还画旧项，点击会转发到错误索引）。面板与 AI 用量岛互斥，打开一个先关另一个。
22. **MFT/USN 原始卷句柄需要管理员**：`CreateFileW("\\\\.\\C:", GENERIC_READ, ...)` 在普通完整性进程返回 Win32 5（`ERROR_ACCESS_DENIED`）。**常驻 Shell 进程不能自己做全盘索引**；要么一次性安装提权 helper/service（Everything 模式），要么退回用户级目录遍历 + `ReadDirectoryChangesW`。别在 UI 线程遍历。
23. **`spikes/index-probe` 与 `spikes/wpe-host` 都是独立 workspace**：各自有 `[workspace]`，不属于主 workspace（`cargo metadata` 不应包含它们）。构建用 `CARGO_TARGET_DIR=G:/Coding/tmp/...`，不要污染主 `target/`。
24. **不要在 `with_app` 闭包里再调 `with_app`**：`menu_bar_clicked` 原来直接调 `app::tray_activate`，后者内部再 `with_app` → `try_borrow_mut` 失败 → 打印 `el dock estaba ocupado; se ignora` 并丢掉点击。现在 `MenuBar::click` 只记录 `pending_tray = (index, event)`，由外层在同一借用里转发给 `host.activate`；右键同样。任何「Bar 回调 → App 状态」的转发都要走这个模式（或 `PostMessage` 回自己的窗口）。
25. **托盘溢出面板的指针离开判定**：面板打开时 `build` 会把 `triggers_span` 换成溢出按钮的 span，`pointer_moved` 在 y < 栏高时用这个 span、在 y ≥ 栏高时用 `panel_span`。不要把它改回 AI 岛的 `triggers_span`，否则鼠标从按钮往面板移动的途中就会把面板关掉。
26. **WPE 类名不是 `WPEVideoWallpaper`**：本机桌面窗口是 `WPEDesktopDX11Window`（标题 `WPELiveWallpaper`），挂在 `Progman` 的子 `WorkerW` 下；`WPEVideoWallpaper` 是另一种内部类。窗口树判定用类名 + 父子关系，不要用标题。
27. **WPE 会自己写宿主样式/属性**：`GWL_EXSTYLE=0x080000A0`、`SetPropW(host, "WallpaperEngineParent", 1)`。产品宿主不要在 WPE 认领后覆盖这两个值；判断「WPE 已认领」可以直接读它们。
28. **停 Explorer 会触发 Windows 自动重启**：Phase 1 实测 Windows 起了新 Explorer（pid 20364）并打开空白窗口；它没抢 harness 的 Progman，但产品化必须用 P3 或别的机制避免双 shell。**杀 Explorer 前必须告诉用户这个副作用。**
29. **WPE 提权/UIPI**：Winova 提权而 WPE 是 Medium 时，WPE 发给宿主 `0x052C` 可能被 UIPI 拦截。产品化要么两者同完整性，要么让宿主不提权只做窗口。
30. **FFE 的 WebView2 用户数据默认写 C 盘**：测量/运行前把 `LOCALAPPDATA` 指到 G；否则 C 盘 3GB 很快被吃。FFE 构建的 `ssh2` 必须用 WinCNG，不要开 `vendored-openssl`（MSYS Perl 缺 `Locale::Maketext::Simple`）。
31. **FFE 的 10k 列表必须窗口化**：`VIRTUALIZE_THRESHOLD=200`、overscan 4、rAF scroll；否则一次渲染 10k DOM 节点，内存/CPU 爆炸。行高按固定值算，长文件名换行可能轻微错位（未在真实目录暴露）。
32. **Files（C#）不是可选项**：MSIX 包身份缺失导致 `0x80073D54`；且用户明确不要 .NET GC。不要再装 .NET SDK 或尝试 `Add-AppxPackage -Register`。
33. **`cargo test` 的 ignored 项不是自动跑的**：`copy_data_adds_and_removes_an_icon`、`switching_to_another_device_takes_effect`、媒体探针都需要手动 `--ignored`，而且会操作真实系统（托盘窗口/默认音频设备/播放器）。
34. **不要用 `PostMessage` 给 `Progman`/WPE**：WPE 的 `0x052C` 是它发给宿主的，宿主只负责收；Winova 不要主动向 WPE 窗口发消息（除了自己的窗口）。
35. **GDI 句柄不是 HGLOBAL**：`CF_BITMAP`(2) / `CF_METAFILEPICT`(3) / `CF_PALETTE`(9) / `CF_ENHMETAFILE`(14) 放在剪贴板上的是 **GDI 对象句柄**，对它调 `GlobalSize`/`GlobalLock` 是未定义行为。2026-12-05 实测 6 次跑里 3 次 `STATUS_HEAP_CORRUPTION`，崩点固定在读完 `CF_DIB` 之后——因为 Windows 给任何 DIB 自动合成 `CF_BITMAP`，紧接着枚举到它。修法是 `clipboard::is_gdi_handle()` 直接跳过、只留 id 与名字（DIB 已有同一份像素，metafile 从字节也重建不了）。**判据：10 次连跑 0 崩。** 别把它当成并发问题——加锁修不好它，我在这上面浪费了一轮。
36. **剪贴板读写必须走 `clipboard::with_clip_lock`**：`OpenClipboard` **不排他**（实测：另一个进程在持有时照样能打开），所以本进程两个线程能同时进剪贴板；写侧 `EmptyClipboard` 释放句柄时读侧正拷那个句柄 = use-after-free。模块内部已锁，**调用方也必须用它**（集成测试自己写 DIB 时没走，崩了）。跨进程没法互斥，只能靠重试循环兜。
37. **剪贴板历史不持久化，这是定案**：Windows 自己也不——25 条历史活 `cbdhsvc_*` 服务内存里，重启/注销即清空，只有用户主动 pin 的才加密写进 `%LOCALAPPDATA%\Microsoft\Windows\Clipboard\Pinned\`。Winova 取 500 条 + **24MB 双上限**（`HISTORY_CAP` / `MAX_HISTORY_BYTES`），纯内存，超限先触发者为准。**不要再提议引入 SQLite / redb**：redb 5.0 一个月发 4 个版本、turso 官方自定 beta，而这是「追加、按下标取、丢最老」的形状，一个日志就够——何况连日志都不需要。将来做 pin 时用单个 JSON 全量重写（`widgets.json` 的先例），不要分段日志+崩溃恢复那一套。
38. **剪贴板集成测试的断言别绑「最后一次尝试」**：写侧单次成功率约 70%（capture worker 同时在读，抢得比外部进程凶），所以 `capture-test-0199` 未必是最后落地的。判据改成「最后一条**成功写入**的 index」，并把 `pushed == written` 放宽成 `pushed <= written`——worker 会 coalesce 连续更新，合并是对的，少一条不等于丢一条。
39. **密码不是「不能复制」，是「不能保存」**（用户 2026-12-05 拍板）。复制与粘贴永远走系统剪贴板，我们不拦；拦的只是「进历史」。实现分两层：**先认 Windows 官方标记**，再用正则兜底。四个标记的语义不一样，别弄混：`ExcludeClipboardContentFromMonitorProcessing`（KeePass/KeePassXC）与 `Clipboard Viewer Ignore`（老工具）**存在即跳过**；`CanIncludeInClipboardHistory`（Bitwarden）与 `CanUploadToCloudClipboard` **只认 DWORD 0**，看存在与否不够。读 DWORD 时注意有些程序 `SetClipboardData(id, NULL)` 不带值，那也按 0 处理——但只能对「已存在」的格式这么读，否则每个缺席的格式都成了拒绝。
40. **命中就静默跳过，绝不留痕**。设计稿 v1 最早画了「含密钥，未保存」的空壳卡片，被否：**那张卡片本身就在广播「这里刚才有个密码」**，等于泄露一次。正确行为是历史看起来跟没复制过一样。计数只在 `clipboard::withheld()` 里给日志用，**不许上 UI**。
41. **`restore()` 写回时必须挂标记**：`ExcludeClipboardContentFromMonitorProcessing` + `CanUploadToCloudClipboard=0`。否则我们自己的 capture 会看见这次写入，把同一条再收一遍，每粘贴一次列表就整体上移一格。这两个标记**不影响 Ctrl+V 的内容**，只拦历史与同步。判据：`clipboard_capture::secrets_paste_but_never_stay`。
42. **正则兜底只能抓形状明确的密钥**（PEM 私钥、JWT、`sk-`/`AKIA`/`ghp_`/`xoxb-`/`AIza`/`sk_live_`）。它抓不到 `hunter2` 这种纯文本密码——**任何方案都抓不到**，那是密码管理器贴标记的职责。别向用户承诺「密码一律不入库」；能承诺的是「主流管理器标记的一律不入库，明显 token 形状的一律不入库」。前缀匹配必须要求词边界 + 后续 token 字符，否则 README 里的 `task-list` 会被当成 API key。
43. **`TextStyle` 默认不换行**（`SetWordWrapping(NO_WRAP)` + `PARAGRAPH_ALIGNMENT_CENTER`）。所以任何"多行"效果以前都不存在：`text_brush_clamped` 实际画出的是**一行 + 省略号，再在整框里垂直居中**，字号越大框越偏心眼。要换行必须 `.wrap()`（`TextStyle.wrap` = true → WRAP + PARAGRAPH_NEAR）。**行高要用独立探针 `measure("Mg")` 量**，别拿 `measure(整段).height` 当行高——那是全部行的高，框会跟文本一样高，等于没裁。
44. **玻璃上的渐隐不能"取面板色"**。面板是玻璃，屏上颜色 = tint 叠在壁纸上的结果（实测 197,197,199，而 tint 的 RGB 是 246,246,248）。按 surface 色画渐隐，浅色主题只差 14 级，肉眼为零（就是这样白改了三轮）。改成**墨色 scrim**，强度直接写进渐变终点的 alpha（`SHELF_INK_LIGHT=84` / `DARK=140`），精灵 `SetOpacity` 保持 1.0，这样才能用像素量出来：实测 197 → 151。**2026-12-05 23:00 用户要求去掉这层渐隐，代码已整体删除（`fade_brush` / `SHELF_FADE` / `SHELF_INK_*`）；本条只作考古，别照着恢复。**
45. **缩略图解码只认 24/32bpp `BI_RGB`**，其它（调色板、位压缩、BITFIELDS）一律返回 `None` 让卡片留灰块——贴错图比灰块更糟。两个必踩的坑：**行序**（`biHeight` 正数=底朝上，要翻）和 **alpha**（BI_RGB 的第四字节是垃圾，必须钉 255，否则截图会变成"透视到壁纸"的洞）。判据：`clipboard::tests::dib_decodes_top_down_and_opaque`。
46. **图标是描边线画的，不是填充**。`muelle-canvas` 的 `polygon()` / `Path::build()` 一律 `EndFigure(CLOSED)`，所以尖括号会被闭合成三角形；要用 `stroke_polyline()`（走 `Builder::open_end()`）。半圆用采样折线（22px 下一段不到 1px），别赌贝塞尔控制点。
47. **卡片图标按内容形状选，不按应用**：文件→文件夹、http(s)/www./mailto→链条、首词是 cargo/git/pwsh 等→终端、含 `{`/`->`/`::`/`</`→尖括号、其余→文档。判错只影响装饰，别为它加启发式。
48. **`clip_thumbs` / `clip_picture` 是两回事**：卡片是 `HashMap<seq, LabelBrush>`（上限 64，满了整清），预览是**单槽** `(seq, w, h, brush)`——预览每帧重绘，不缓存就等于每帧上传一张整屏截图。`.ok()?` 的失败要落到灰块，不能把整行丢掉。
49. **单击执行 + recent 提权 = 两次真重启**（2026-12-05 22:57 / 20:09，`System/1074` 发起者是 `winova.exe`）。搜索面板 `WM_LBUTTONDOWN` 命中行立刻 `activate()`；探针在 **Search 模式**给"剪贴板来源栏"发的坐标被 `rail_hit()` 拒绝（`mode != Clipboard`）后落到列表行，直接执行了"关机"/OBS/"重启"，执行过的动作又进 recent 并排到空查询第一行，于是同一坐标越点越危险。修法已落地：`power_verb()` 六项不进 recent + 首次点击只上膛、二次点击/Enter 才执行、Esc/移动选择/改查询解除。**探针发坐标前先读 mode；任何"单击即执行"的新行都要问一遍误触代价。**

---

## 11. 路线图与下一步（按优先级，含批准门槛）

### 11.1 关键路径（Explorer 完全退出的最短闭环）

```
WPE 宿主产品化 ─┐
桌面图标层 ──────┼→ P3 Winlogon Shell（Explorer 不启动）→ Explorer 完全退出
托盘宿主真实验证 ┘
文件管理器选定/接入（独立进程）
```

### 11.2 立即建议（下一步，需用户点头）

1. **rustyfiles portable bake-off**（1 天，路径 A）：10k/100k、空闲 CPU/内存、滚动/右键/预览/拖放/复制/搜索。**需要用户批准下载/运行**；停 Explorer 复测再单独批准。
   - 判据：私有内存明显低于 Explorer 384–478MB；空闲 CPU 接近 0；10k 不未响应；UI 用户认可。
   - 失败 → Atlas，再失败 → MTT，都不行 → Winova D2D + rust-explorer donor 自研。
2. **修 8 个托盘/HUD 审查问题**（§5.5.1）：用户已同意，低风险，补单测。
3. **WPE 宿主产品化**：把 `Progman`/`WorkerW` 搬进产品；先做「无 Explorer 时壁纸可用」，再做图标层。
4. **桌面图标层设计稿 + 最小实现**：图标显示/双击/右键/显示桌面；这是用户硬需求，也是 P3 的前提。

### 11.3 需要用户批准的真实验证

- 托盘宿主杀 Explorer（§9.4 A）。
- P3 `--install-shell` + 重启登录（§9.4 B）。
- WPE `--host` / 停 Explorer（§9.4 C）。
- rustyfiles 下载/构建/停 Explorer 复测（§9.4 D）。

### 11.4 功能待办（按优先级）

1. **显示桌面**：Win+D 语义 + 菜单栏最右按钮。
2. **桌面图标层**：图标、双击、拖放、右键、重命名/删除/新建文件夹。
3. **文件管理器**：选型 → 独立进程接入 → 默认文件管理器 → Win+E/Dock 启动。
4. **WPE 宿主**：产品化 + 长稳/分辨率/休眠验证 + 双 shell 处理。
5. **托盘宿主真实测试**：Explorer 不在时的图标/点击/右键/溢出/恢复。
6. **P3**：真实安装/重启/回滚；与桌面层联调。
7. **索引**：修 USN Win32 87；决定提权 helper/service 架构；接入 launcher/文件管理器。
8. **多显示器 P0.5**：HUD/Launchpad 跟随活动屏（P1a 每屏菜单栏用户单屏暂缓）。
9. **8 个审查问题**（§5.5.1）。
10. **还原飞行（genie restore）**、Esc 真实按键、托盘 `announce()` 实测。
11. **日期/小组件面板**：日期点击复用 Windows 原生通知中心/日历；小组件作为后续独立功能待办，不重复自研日历。

当前落实：控制中心与网络图标复用 Windows 快速设置面板（Win+A）；日期复用 Windows 通知中心/日历（Win+N）；语言菜单列出已安装键盘布局，并枚举 Windows TSF 启用的输入法配置，输入法选择调用 TSF 激活并向原焦点窗口请求对应语言布局。新字体栅格化对照因两边字号未能对齐，已暂停，不作为选型依据。

### 11.5 多显示器 P1（暂缓，用户单屏）

- `app.rs` 的菜单栏创建改成按 `reconcile_plan` 每屏一个 `WinovaMenuBar`（独立 AppBar）；HUD 跟随指针所在屏或主屏（配置项）；Dock/Launchpad 只在主屏；托盘图标只在主屏菜单栏。按 `device` 作为稳定 key，热插拔只增删对应窗口。
- 本机只有 1920×1080 单屏，多屏几何只能靠单测（负坐标、主屏在右、混合 DPI），真实多屏视觉无法在这里验收。

---

## 12. 决策记录（为什么是现在这样）

1. 命名从「Advanced UI」「Muelle」改为 **Winova（新窗）**；Logo 选「冰川 Glacier」方向。
2. Launchpad 第一版被否（「贼鸡巴丑，还有分层的渐变」）→ GlassDock 参考、自己重绘、只保留一层模糊。
3. Launchpad 背景反复：host backdrop → 截屏模糊 → 用户说「不要截屏，就用之前那种，也别适配 WPE」→ 最终 host backdrop，不做快照。**不要往截屏方向改。**
4. Launchpad 非 topmost 是为了 Dock/菜单栏在它上面；后来改成「topmost 但排在 Dock 下面」以压住应用窗口。
5. HUD 颜色必须跟 Winova 主题，不做第二套深色。
6. 音量图标点击弹我们自己的 HUD，不弹系统面板。
7. **P2.5 曾收窄为「不做壁纸层、桌面图标层」——2026-11-19 用户明确改口：桌面图标要做、WPE 兼容宿主要做。旧决策作废。**
8. 托盘宿主只在 Explorer 不在时注册 `Shell_TrayWnd`，绝不劫持。
9. P3 只改官方配置项 `Winlogon\Shell`，不做注入；guard 必须能还原。
10. 测试不使用自动化输入；交互走 `PostMessage`。
11. **文件管理器：用户 2026-11-19 要求 Rust、无 GC、独立进程、不嵌入 Dock；排除 C#/.NET（Files）。FFE 补丁版资源达标但 WebView2/JS GC + UI 不喜欢，不作为首选。**
12. **WPE 方案：只靠公开 Win32 窗口契约（Progman/WorkerW/0x052C），不注入、不 Hook；Phase 1 已证明壁纸可渲染。若最终失败，用户接受方案 B（最小 Explorer 只做壁纸/图标）。**
13. **不做截屏壁纸、不适配 WPE 渲染内部；Launchpad 仍用 host backdrop。**
14. **桌面图标倾向自绘 D2D（视觉统一），不复用 `SysListView32`；复用系统 `IContextMenu`/`IFileOperation` 做行为。**（方向，未实现）

---

## 13. 术语

- **genie**：窗口最小化/还原的形变动画。
- **calm_windows**：提前关闭被跟踪窗口的系统转场，避免双重动画。
- **替身（stand-in）**：genie 期间用 DWM thumbnail 覆盖原窗口位置的临时窗口。
- **AppBar**：Windows 工作区预留机制，Dock/菜单栏用它占位。
- **WPE**：Wallpaper Engine；现在要做兼容宿主。
- **Progman / WorkerW**：WPE 桌面挂载所需的窗口层级；Win11 下 WorkerW 是 Progman 的子窗口。
- **`0x052C`**：WPE 用来要求宿主准备壁纸层级的未文档化消息；wParam=0xD、lParam=1。
- **`WPEDesktopDX11Window`**：本机 WPE 渲染窗口类名。
- **FFE**：`vendor/FileExplorer`（Tauri/React），未接入；补丁副本在 `G:/Coding/src/ffe-bakeoff`。
- **岛（island）**：菜单栏中间的下拉面板（现在只剩用量）。
- **HUD**：右上角音量/设备/混音器/媒体卡片。
- **MFT / USN**：NTFS 主文件表 / 更新序列号日志；索引探针用。
- **方案 B**：WPE 兼容失败时的兜底——保留最小 Explorer 只做壁纸/图标。

---

## 14. 下一个模型的第一小时（照做）

1. `cd G:/CodeProject/AdvancedUI && df -h /g /c`（C 只剩 3GB）→ `cargo check -p winova` → `cargo test -p winova && cargo test -p muelle-shell`。
2. 读本文 §0.1（用户终局目标）、§1.1（红线，尤其第 12 条已改写）、§3.4（WPE 契约）、§5.13（文件管理器选型）。
3. 读 `HANDOFF-CONTEXT.md` §7（explorer 依赖与 P3 风险）、§3.2（不重复造轮子的执行方式）、§4.5（webview 边界）；**注意其过时结论**。
4. 读 `apps/dock/src/hud.rs` 顶部注释、`media.rs` 的 `artwork_bytes`、`tray.rs` 顶部注释、`shell_startup.rs` 顶部注释、`displays.rs` 顶部注释。
5. 读 `spikes/wpe-host/src/main.rs`（宿主契约）与 `G:/Coding/tmp/wpe-phase1/run.py`（Phase 1 编排）；读 `spikes/index-probe/README.md`。
6. 用 `scripts/hud-shot.py WinovaHud 0x8033` 截一张，确认 HUD 当前视觉状态（深色主题）；菜单栏中间现在只有 AI 用量岛，媒体只在 HUD。
7. 需要动 Explorer / 注册表 / WPE 宿主前，**先问用户**（§9.4）。
8. 视觉改动每步截图；不要一次交付一坨。
9. 不要把「实验成功」写成「产品完成」：WPE 只是 harness 成功，产品里还没有一行宿主代码；桌面图标、显示桌面、文件管理器都还没有。

---

_本文与 `HANDOFF-CONTEXT.md` 是接手的全部上下文。代码、`docs/THIRD-PARTY.md`、`docs/screenshots/`、`.workbuddy/agent-status/`、`G:/Coding/tmp/wpe-phase1/result.json`、`spikes/index-probe/result.json` 是补充证据。_
