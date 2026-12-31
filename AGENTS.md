# AGENTS.md — Winova 的项目契约（给所有 AI agent 与贡献者）

> 这份文件写**范围决策**：Winova 要做什么、明确不做什么、为什么、以及对外怎么解释。
> 操作手册（构建、红线、验证纪律）在 `CLAUDE.md`；现场状态与坑在 `HANDOFF.md`；历史论证在 `HANDOFF-CONTEXT.md`。
> 三者冲突时：**范围以本文为准，实现细节以 `HANDOFF.md` 为准。**

## 1. 一句话定位

Winova 是 Windows 的**外壳与关联系统服务替代**（shell & shell-services replacement），不是皮肤、不是任务栏美化、不是 Explorer 补丁。
目标形态：**登录后由 Winova 体系接管桌面与外壳服务，`explorer.exe` 不驻留**，并逐步替代原先由 Windows 多个外壳/后台服务（`explorer.exe`、`StartMenuExperienceHost`、`SearchHost`、`SearchIndexer` / Windows Search、`ShellExperienceHost` 等）承担的功能。
判定标准（2026-12-19 更新）：旧的 `1+1<2` / `1+1<1`（并存期或单进程对单进程）口径已过时。现在的总账判据是：**Winova 体系内所有常驻进程/服务加起来的总资源占用（内存、CPU）低于被其逐步替代掉的那一组 Windows 原生系统服务之和**，同时响应更快。

## 2. 范围取舍总表

### 2.1 明确放弃（不实现，接受功能缺失）

| 被放弃的东西 | 原本由谁提供 | 放弃理由 | 用户能感知到的后果 | 现有替代 |
|---|---|---|---|---|
| 系统开始菜单、系统搜索框（`search:`） | explorer / StartMenuExperienceHost / SearchHost | 与 Launchpad、自研智能搜索重复；且是 explorer 侧最重的部分（本机 SearchHost 134 MB + StartMenuExperienceHost 150 MB） | `Win` 不再弹系统开始菜单；系统搜索界面不再出现 | Launchpad（已有）+ **自研智能搜索（`Win+S`，见 §2.2 第 9 项）** |
| Snap 布局面板（`Win+Z`） | explorer | 用不上；自绘一套吸附逻辑性价比极低 | `Win+Z` 无反应，最大化按钮悬停不出布局网格 | 无（手动拖窗口尺寸） |
| 拖到屏幕边缘自动吸附（Aero Snap） | explorer | 同上，属于同一套实现 | 拖窗口到边缘不再半屏/四分之一屏 | 无（可后续用 `SetWindowPos` 自己做，优先级最低） |
| 虚拟桌面 / 任务视图（`Win+Tab`） | explorer | 用户不用，且 `IVirtualDesktopManagerInternal` 未公开、每个 Win11 版本换 GUID | `Win+Tab` 无反应；没有多桌面 | 无 |
| 任务栏 Jump List（图标右键的最近文件/固定项） | explorer | 需要维护每个 app 的 `AutomaticDestinations` 解析 | 右键 Dock 图标没有"最近打开" | Dock 右键菜单（自绘，已有） |
| `ITaskbarList3` 三件套：任务栏进度条、缩略图工具栏按钮（THUMBBUTTON）、覆盖图标（overlay） | explorer | 属于任务栏 API，第三方 app 调了也只能静默失败 | Chrome 下载进度、微信未读角标、部分安装器进度**不会显示在 Dock 上** | 无（这是已知兼容性破口，见 §3.3） |
| Aero Peek / 右下角"显示桌面"热区 | explorer | 与 Dock 交互冲突 | 悬停右下角不再临时透视桌面 | `Win+D` 自研 |
| 任务栏系统托盘的原生溢出面板 | explorer（Win11 是 XAML） | 我们要自建托盘宿主 | 无 | 自绘托盘面板 |
| 任务栏右键菜单（任务栏设置 / 任务管理器） | explorer | 任务栏本身不存在 | 无 | Dock 右键菜单 |
| Widgets / 资讯 / 聊天（Teams） | explorer + 包应用 | 与产品定位无关 | 无 | 无 |
| 系统任务栏的自动隐藏 | explorer | 用 Dock 自己的隐藏逻辑 | 无 | Dock 自动隐藏 |
| `Win+X` 高级用户菜单 | explorer | 依赖开始菜单按钮窗口 | `Win+X` 无反应 | 可选：自绘一个（低优先） |
| 每显示器独立任务栏 | explorer | 先只做主屏 Dock | 副屏无 Dock | 后续按需 |
| CPU 纯软件渲染模式（强制 WARP） | 自研可选开关 | DComp 合成纹理仍在系统/显存路径，强制 WARP 仅把栅格化挪到 CPU、推高功耗与帧延迟、省不了实质内存（`device.rs` 已保留无硬件/丢设备时的自动 WARP 兜底，2026-12-19 决定不做） | 无主动切换开关 | 自动 WARP 兜底 |
| 全屏游戏/全屏应用期间弹出音量 HUD | Windows 原生 OSD（未公开 `CreateWindowInBand(ZBID_*)`） | 真独占全屏下普通 Win32 顶层窗必踢游戏回桌面、DLL 注入 Hook Present 触犯反作弊与零注入红线；无边框全屏下弹窗也会在 MPO 平面不足时打断 Independent Flip / 引发 VRR 闪烁（2026-12-19 决定全屏下静默调音、不弹 HUD） | 全屏游戏/全屏视频期间按音量键只改音量、不弹浮动条 | 切回桌面或通过菜单栏查看音量 |

**写这些不是为了省事，是为了诚实**：开源时必须让用户在上手前就知道"换掉 explorer 会失去什么"，避免"装了才发现右键没有跳转列表"这种落差。

### 2.2 必须自研（不自研就没有"只有 1"）

按重要性排序，任缺一项都不能把 explorer 拿掉：

1. **托盘宿主**——QQ/微信/输入法/显卡驱动/网盘的图标全靠它。机制：注册自己的 `Shell_TrayWnd` 窗口类 + 广播 `TaskbarCreated`，接收 `Shell_NotifyIcon` 转来的 `WM_COPYDATA`（`dwData` 是**消息种类**，本项目实测 1=AppBar、2=图标、3=位置查询；网上资料编号不一致，以 `crates/muelle-shell/src/tray.rs` 注释为准）。**已实现且 2026-11-25 复验协议通**（杀 explorer 后图标全部重现），剩点击/右键转发验证。
2. **`Alt+Tab` 切换器**——explorer 不在就没人处理这个组合键。用 `WH_KEYBOARD_LL`（项目红线唯一允许的钩子）+ 自绘窗口列表，按 Alt 松开提交。
3. **`Win` 键路由**——`Win` 单击 → Launchpad（已有）；`Win+方向/` `Win+D` 自己算窗口位置。
4. **工作区（work area）管理**——`SHAppBarMessage` 需要 explorer 的 AppBar 服务，没有 explorer 就失效。改为自己 `SystemParametersInfo(SPI_SETWORKAREA)` 保留 Dock/菜单栏占用的边，并处理 DPI 变化与显示器热插拔。
5. **`Progman` / `WorkerW` 兼容层**——**关键且容易被忽略**：Wallpaper Engine 是把壁纸窗口挂到 explorer 创建的 `Progman` → `WorkerW` 层级上的。没有 explorer 就没有这两个窗口，用户的动态壁纸会直接黑掉。Winova 必须自己按同样的类名创建这层窗口，WPE 才能继续工作（详见 `docs/roadmap-solo-shell.md` P3）。
6. **通知中心**——唯一干净路径是 `UserNotificationListener`，它要求**打包身份**（MSIX 或 sparse package）+ `userNotificationListener` capability，且首次运行要用户授权。裸 exe 拿不到别的应用的通知（详见 §3.4）。
7. **`Win+D` / `Win+M` 显示桌面、`Win+E` 打开 Fileman**——自研热键。
8. **剪贴板历史（`Win+V`）**——原来由 ShellExperienceHost 提供；想要就自己 `AddClipboardFormatListener` 存历史，不想要就列为放弃项。**已决定并入智能搜索面板**（见第 9 项），不再单独开一个 `Win+V` 浮层。
9. **蓝牙与设备电量小组件**——`widgets::battery` + `muelle_shell::bluetooth_battery`，事件驱动（`DeviceWatcher` + PnP `ContainerId`）展示已连接蓝牙设备与电量；**台式机（`BATTERY_FLAG_NO_BATTERY`）不显示本机电量**，仅笔记本显示本机电量。
10. **智能搜索（Spotlight 的进化版，`Win+S` 调用）**——**用户明确要求，不是可选项**。它不是"开始菜单搜索"的复刻，而是一个统一命令面板：
   - 应用（含 UWP AppID、快捷方式、绿色 exe）、文件/文件夹、**文件内容**、设置页、窗口切换、系统动作（关机/锁屏/音量/Wi-Fi）、计算与单位换算、剪贴板历史；
   - "搜难找的东西"= 深层路径、控制面板 CLSID、计划任务、服务、环境变量、最近文档、拼音首字母与别名容错；
   - 文件索引走 NTFS USN Journal 增量（不做全盘轮询），内容检索**先复用 Windows Search 索引**（`ISearchQueryHelper`），不自己造全文索引引擎；
   - 详细里程碑见 `docs/roadmap-solo-shell.md` P2.5。

### 2.3 保留依赖 explorer 的能力（不接管，接受它在时才有）

- `SHAppBarMessage` 的全局 AppBar 注册（我们自己不用，但别人用得到）。
- 第三方 shell 扩展（右键菜单里的 7-Zip / TortoiseGit 之类）——由 `shell32` 加载，不依赖 explorer 进程本身，**大概率仍可用**，需实测。
- 文件对话框、`IFileOperation` 复制/删除进度、回收站——`shell32` 提供，不等于 explorer 进程。
- OLE 拖放、`IShellItemImageFactory` 缩略图——不依赖 explorer 进程。

**2026-11-25 P0 实测补充**：
- `ms-settings:`（以及一切 UWP 协议激活）在**有 explorer 的机器上也可能失败**——本机 `Start-Process "ms-settings:"` 在 explorer 在/不在时都返回 `0x80040900`（`ERROR_NOT_FOUND`，无协议关联）。所以"UWP 打不开"不能归因于去掉 explorer，判定此项要看具体机器。
- 系统 toast 在无 explorer 时**API 调用成功但横幅不渲染**（两次发 `ToastNotificationManager` + 立即截图，右下角无卡片）。通知中心必须自己实现，**不能指望系统 toast 兜底**。

### 2.4 生态与扩展（2026-11-30 定案，**未开工**）

**定位**：官方只做"没有它就不成立"的扩展，剩下的交给社区。生态是留存手段，不是功能清单——别人愿意为它写东西，前提是他们自己也想用。

**进程模型（硬约束，不可协商）**：扩展与第三方小组件**必须跑在独立进程**，主进程只负责合成与调度。

| 约束 | 内容 | 理由 |
|---|---|---|
| 不加载代码 | 主进程不 `LoadLibrary` 任何扩展 DLL，只走命名管道 + 共享纹理 | 第三方代码崩了不能连累桌面；主进程一崩就是黑屏 |
| 崩溃隔离 | 扩展崩溃或超时，只让那块 widget 显示占位与"重试" | 稳定性口碑毁一次就够 |
| 资源计账 | 扩展的内存/CPU 算在扩展进程上，资源预算只核算主进程 | §5 第 2 条约束主进程，不约束扩展 |
| 允许的例外 | 扩展进程里可以自由用 WebView2 / 脚本运行时 | 这是进程隔离换来的最大好处：重依赖不进主进程 |

**版本化契约**：扩展只看到 manifest + 稳定命令集，**不暴露 Rust 结构体**。ABI 只增不改；破坏性变更必须换 major 并同时支持两代。

manifest 至少包含 `id`、`name`、`version`、`min_shell`（外壳 ABI 版本）、`entry`、`surfaces`（`widget` / `panel` / `command`）、`permissions`（文件范围、网络、启动进程、读通知）、`resources`（内存与 CPU 上限）。

**分发**：不做服务器。一个 GitHub 仓库放 `index.json`（PR 提交、人工审），安装/卸载走 `winova.exe --ext-install/--ext-remove`。签名可选，装未签名扩展时必须明确告知。

**待办（暂未开工，2026-12-19 记入）**：**手机深度集成扩展**——在本地/蓝牙链路（无云端/不依赖 Explorer 的"手机连接"后端）实现与任务栏/菜单栏集成的能力（例如本地收取验证码、设备状态与快捷联动），按本节硬约束以独立扩展进程运行。

**待办（暂未开工，2026-12-30 记入）**：**电脑 ↔ 手机护眼模式同步**——开启/关闭 Winova 自研护眼模式（夜间模式）时，通过本地 Wi-Fi（`winova-drop` 状态接口 + 手机端 iOS 捷径 / Android MacroDroid·Tasker 自动化）同步切换手机系统夜览/护眼模式（后续连同自研夜间模式一起评估单向/双向联动方案，暂不开工）。

### 2.5 桌面与文件管理器：共享规则，不共享进程（2026-12-05 定案）

**不做"集成壳化"**。桌面图标层留在 `winova.exe`，浏览窗口留在 `winova-fileman.exe`，两者不合并成一个进程/一个窗口，即使那样"看起来更像 Finder"。

- **理由**：`winova-fileman.exe` 是 IFEO 里 explorer 的重定向目标，第三方软件"打开文件位置"、`start .`、`SHOpenFolderAndSelectItems` 全落在这个进程上。桌面跟它同生共死，等于让最容易被外部触发的东西决定桌面能不能活。macOS 的 Finder 能兼任桌面，是因为那边文件系统只有一个门面；Windows 没有这个前提。
- **共享的是规则，不是进程**：`crates/muelle-files-view`（放置几何、框选、Ctrl/Shift 选择语义、Windows 名称规则）。谁要画文件网格就调它，各自保留窗口、进程、崩溃边界。
- **判断抽象对不对**：抽出去的代码里一旦出现 `if is_desktop`，那一块就不该抽，搬回调用方。
- 实现细节与迁移顺序见 `HANDOFF.md` §5.8。

## 3. 三个必须提前说清的硬事实

### 3.1 explorer.exe 无法保证"永不出现"

以下任一情况都会把 `explorer.exe` 拉起来：用户双击文件夹、`start .`、部分安装器、任务管理器"重启资源管理器"、计划任务、Windows 更新后的组件、UWP 的 `Launcher.LaunchFolderAsync`。

**能做到的是**：把它"接住"——用 `Image File Execution Options` 的 `Debugger` 指向 `winova-fileman.exe`，或改 `Folder` 的 `shell\open\command`，让"打开文件夹"这类调用落到 Fileman；再加一个"检测到 explorer 启动即结束"的守护。对外表达不要吹成"explorer 绝对永不拉起"，实话实说是"默认不驻留、被拉起即拦截或退出"。

### 3.2 `Winlogon\Shell` 切换必须有退路

- 值写在 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`（部分场景也读 `HKCU` 同名键）。
- 切换前必须准备：`--restore-shell` 命令行、安全模式下的还原脚本、一个独立于 Winova 的还原快捷方式（否则 Winova 崩了就是黑屏，只能进安全模式）。
- Winova 必须实现 `WM_ENDSESSION` 清理、崩溃后 `--guard` 拉起、以及"连续崩溃 3 次自动回退 explorer"。

### 3.3 第三方应用兼容性是最长的尾巴

没有任务栏，`ITaskbarList3` 调用会失败；没有 `Shell_TrayWnd`（如果托盘宿主没做好），`Shell_NotifyIcon` 返回 `FALSE`，某些程序会认为"托盘不可用"而改变行为（最小化后消失、拒绝启动）。这类问题只能靠"跑一遍常用软件"逐个发现，不能靠设计规避。`YASB` 社区的经验是：没有 explorer 时，有些 app 会直接崩，需要`tasks` 之类的服务兜住。

### 3.4 通知：不打包就拿不到

`UserNotificationListener` 需要 AppxManifest 里声明 `userNotificationListener` capability，且用户在系统设置里授权；未授权时 API **静默失败**（返回空列表，不抛异常）。三种选择：

1. 做 sparse package（保留裸 exe，加一个 MSIX 身份包）→ 能拿全系统通知，代价是安装步骤变复杂；
2. 只做"自己发的通知"→ 简单，但别的应用的通知仍然走系统 toast（explorer 不在时是否还能弹，需实测）；
3. 完全不做通知 → 列进 §2.1 放弃项。

## 4. 开源参考（不要重复造轮子）

| 项目 | 许可 | 能借什么 | 不能借什么 |
|---|---|---|---|
| [ManagedShell](https://github.com/cairoshell/ManagedShell) | Apache-2.0 | **托盘 Tray service、任务栏 Tasks service、AppBar 窗口类的完整实现思路**（C#，可读可移植，保留 NOTICE） | WPF 依赖 |
| [Cairo Desktop](https://github.com/cairoshell/cairoshell) | Apache-2.0 | "把自己设为 shell"的完整落地经验：workarea 自管、崩溃恢复、开机启动项处理 | .NET 体量（200–400 MB 内存，正好是我们的反面教材） |
| [RetroBar](https://github.com/dremin/RetroBar) | Apache-2.0（同作者，用 ManagedShell） | 极简任务栏 + AppBar 的最小实现 | 同上 |
| [Seelen UI](https://github.com/eythaann/Seelen-UI) | AGPL-3.0（与本项目同族） | **Rust 侧的 Alt+Tab 拦截（`hook_dll` + `windows-keyboard-hook`）、托盘/通知/工作区的 Win32 层设计** | Tauri/WebView 渲染（项目红线禁止常驻 webview） |
| [YASB](https://github.com/amnweb/yasb) / Zebar / brimbar | MIT / 各异（用前逐个核对） | `Shell_TrayWnd` 拦截的**实测细节**：Z-order 抢占、`WM_COPYDATA` 的 `dwData` 语义（各家编号不一致，别照抄）、无 explorer 时的降级 | 轮询式实现（我们禁止轮询系统状态） |
| [WinToastRelay](https://github.com/RavelloH/WinToastRelay) | 开源（用前核对） | `UserNotificationListener` 的可用性实证：打包身份 + 授权流程 | — |
| [ExplorerPatcher](https://github.com/valinet/ExplorerPatcher) / [Windhawk](https://github.com/ramensoftware/windhawk) | GPL 系 | Win11 内部行为知识库（`Alt+Tab`、托盘、任务栏窗口层级） | 它们是**注入/Hook explorer** 的方案，与本项目红线冲突，只看文档不抄代码 |

**结论**：
- 托盘消息协议**不自己发明**，照 ManagedShell / Umbra 文档的机制写，Rust 侧重写约 300–500 行即可，不值得引 .NET 运行时。
- `Alt+Tab`、通知中心、Dock 的**渲染**必须自己做——现有 D2D + DComp 单栈（见 `HANDOFF.md`）不能为了一个切换器再引入 WebView。
- Cairo 的内存占用（200–400 MB）是反面教材：如果 Winova 做成 .NET 那套，整套外壳服务的总账优势直接不成立。

## 5. 对贡献者的三条硬约束

1. **不许为了"功能完整"把 explorer 拉回来当后端。** 需要什么就自己实现，或明确列为放弃项。
2. **不许引入需要常驻 WebView / Electron / .NET 运行时的组件。** 内存目标是立项依据。
3. **每个放弃项都要在这里登记。** 新增"不做"的决定写进 §2.1，新增"要做"的写进 §2.2；不要只存在于聊天记录里。
4. **扩展不得在主进程内运行。** 见 §2.4：第三方代码崩了不能连累桌面。想加一个"顺手"的小组件，也得走扩展进程，不许在主进程里直接写死。
5. **动效与视觉改动：先讲设置联动，再开工。** 动手前必须写清「这次改哪个 token / 跟哪个设置项联动 / 精简档下表现如何」，让用户看过并点头。相似设计复用 token 与绘制配方，不复制粘贴；有注释说明的视觉差异是有意的，不许为了"统一"抹掉。曲线等数值必须有可核查的出处，不许自造参数冒充参考。

## 6. 与其它文档的关系

| 文档 | 作用 |
|---|---|
| `AGENTS.md`（本文） | 范围与取舍，对外开源说明 |
| `docs/roadmap-solo-shell.md` | "只有 1" 的分阶段实施计划与验收判据 |
| `CLAUDE.md` | 操作手册：构建、12 条红线、验证纪律、消息钩子 |
| `HANDOFF.md` | 唯一现场交接文档：当前状态、已踩的坑、未验证项 |
| `HANDOFF-CONTEXT.md` | 历史论证（部分结论已过时） |
| `docs/THIRD-PARTY.md` | 第三方来源与许可记录 |
