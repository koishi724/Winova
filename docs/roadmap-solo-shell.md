# "只有 1" 路线图 — 拿掉 explorer.exe 的分阶段计划

> 配套文档：范围取舍见 `AGENTS.md` §2；现场状态见 `HANDOFF.md`。
> 原则：**每一阶段都能独立回退**，在最后一步之前不碰 `Winlogon\Shell`。

## 阶段总览

| 阶段 | 目标 | 是否改系统 | 预估工作量 | 阻塞关系 |
|---|---|---|---|---|
| P0 | 缺口实测：explorer 不在时到底还剩什么 | 否（仅结束进程） | **已完成 2026-11-25** | — |
| P1 | 托盘宿主（无 explorer 也能收图标） | 否 | 3–5 天 | P0 |
| P2 | Alt+Tab / Win 键 / 显示桌面 热键层 | 否 | 3–5 天 | P0 |
| P2.5 | 智能搜索（Spotlight 进化版，`Win+S`） | 否 | MVP 5–7 天，索引 3 周 | P2（共用热键层） |
| P3 | workarea 自管 + `Progman`/`WorkerW` 兼容层（WPE） | 否 | 3–4 天 | P1 |
| P4 | 通知中心（sparse package + listener） | 加一个 MSIX 身份包 | 5–8 天 | P1 |
| P5 | 文件夹/资源管理器调用接管 | 是（`HKCU\Software\Classes`） | 2–3 天 | P1 |
| P6 | 正式切 shell + 崩溃回退 | 是（Winlogon） | 3 天 | P1–P5 全绿 |
| P7 | 档位化：稳定档 / 完全注入档 | 否（注入仅运行期） | 待估（见下） | 全部之后，且需独立验证 |

**顺序理由**：P1 是唯一"不做就完全不能用"的能力（没有托盘 = 微信/QQ/输入法全瞎）；P3 的 `WorkerW` 是"用户在用 Wallpaper Engine"这个前提下的隐藏硬依赖；P6 放最后，因为它是唯一一步做错会黑屏的。

---

## P0 缺口实测（不动代码）

**目的**：把 `AGENTS.md` §2 的三张表从"推断"变成"实测"，顺便采集立项依据（内存/CPU）。

**做法**：
1. 先记基线：`explorer.exe` 与 `winova.exe` 的 working set / private bytes / 空闲 CPU（`Get-Counter` 或任务管理器，采样 60 s）。
2. **征得用户当次同意后**，`taskkill /f /im explorer.exe`（`HANDOFF.md` 记录过曾同意实测，但每次都要重新确认）。
3. 逐项记录，每项都要有硬判据（截图 / 返回值 / 进程是否存在）：

| 观测项 | 判据 |
|---|---|
| 托盘图标（QQ、微信、输入法、显卡驱动） | 图标是否出现在 Winova 托盘；点击能否弹原生菜单 |
| `Alt+Tab` | 是否有任何反应 |
| `Win` 单击 / `Win+E` / `Win+D` / `Win+S` | 是否有反应 |
| `Win+V` 剪贴板历史 | 是否弹出 |
| 系统 toast（`ToastNotificationManager` 发一条） | 是否弹出、是否进系统通知中心 |
| Wallpaper Engine 壁纸 | 是否还在播放（重点） |
| AppBar 注册（`SHAppBarMessage(ABM_NEW)`） | 返回值 |
| Dock 缩略图 / 窗口预览 | 是否仍能取到 |
| 双击文件夹、`start .` | 落点是什么 |
| UWP 应用启动（设置、计算器） | 能否启动 |
| 右键"打开方式"列表 | 是否完整 |
| OLE 拖放（文件拖进 Fileman） | 是否工作 |
| 系统音量 OSD / 亮度 OSD | 是否出现 |

4. 结束后 `start explorer` 恢复，并把结果回填 `AGENTS.md` §2。

**产出**：一张"失效清单"，直接决定 P1–P4 的优先级是否需要调整。**没有这张表，后面所有工作量都是猜的。**

### P0 实测结果（2026-11-25 22:58–23:03，本机 1920×1080，Winova 双进程 13972 / 24928）

做法：`taskkill /f /im explorer.exe` → 等 3 s → 探针（`G:/Coding/tmp/p0-probe.py`、`hotkey-probe.py`）→ 逐项操作 → `start .` 触发恢复 → 对照重测。全程未模拟鼠标键盘。

| 观测项 | 结果 | 硬证据 |
|---|---|---|
| Dock / 菜单栏 / 控制中心 / 网络面板 | **正常** | 可见顶层窗口 26 → 13，`WinovaWindow` 仍在 [381,1000,1540,1079] |
| 桌面壁纸（Wallpaper Engine） | **正常播放** | `Progman`(0,0,1920,1080) 与 `WorkerW` 均归 winova pid 24928 —— 自建层已生效 |
| 托盘图标 | **正常显示** | `Shell_TrayWnd` 归 winova，rect 全 0（纯消息窗）；explorer 死后图标不消失 |
| workarea | **不回弹** | `SPI_GETWORKAREA` 前后都是 [0,28,1920,997] |
| `ABM_GETTASKBARPOS` | 返回 1 但 rect 全 0、edge=0 → **无有效值** | 探针 `appbar_taskbarpos` |
| 系统 toast | **API 成功、横幅不渲染** | 两次 `ToastNotificationManager` + 立即截图，右下角无卡片 |
| `ms-settings:` | 失败，但**有 explorer 时同样失败**（`0x80040900`）→ 与本测试无关 | 对照两次 |
| `start .`（= 打开文件夹） | **直接拉起 explorer.exe（PID 25708）** | `HKCR\Folder\shell\open\command` = `C:\WINDOWS\Explorer.exe` |
| `Alt+Tab` / `Win+E` / `Win+D` / `Win+S` / `Win+V` / `Win+Tab` | **未能判定** | `RegisterHotKey` 在 explorer 在/不在时**都返回 FREE**，判据无效；红线禁止模拟按键 → 必须真人按 |
| 资源对比 | explorer 433 MB + SearchHost 134 + StartMenu 150 + ShellExperienceHost 109 ≈ **826 MB**；winova 28.3 MB WS / 161.9 MB private（+ guard 0.9 MB） | `Get-Process` 同一时刻采样 |

**四条修正后的结论**：
1. **WPE 壁纸这条风险已降级**：Winova 已经在自建 `Progman`/`WorkerW`，无 explorer 时壁纸照常播放。P3 只剩"长稳 / 分辨率切换 / 休眠唤醒"要验，不用从零做。
2. **`start .` 是最大的日常破口**，而且只需一条用户级注册表就能接住：`HKCU\Software\Classes\Folder\shell\open\command` → `winova-fileman.exe "%1"`。**不需要 IFEO**（IFEO 会连带影响系统内部调用，风险更高）。
3. **通知不能靠系统 toast 兜底**——无 explorer 时它根本不画。P4 的优先级应当提前。
4. **Alt+Tab 这类交互没有自动化判据**，只能列进"待真人手测"，不要用 `RegisterHotKey` 的返回值假装测过。
5. 资源对比强烈支持立项（28 MB vs 826 MB），但要注明**不公平项**：Winova 目前没有开始菜单/搜索/通知这些重组件，且 D2D 的 GPU 显存不计入 working set。

---

## P1 托盘宿主

**现状（2026-11-25 复核，不要重写）**：**协议层已经通了。**
- `crates/muelle-shell/src/tray.rs` 已按真实 wire format 解析：`dwData` 是**消息种类**（1 = AppBar、2 = 托盘图标、3 = 图标位置查询），payload 是 header + **32 位** `NOTIFYICONDATAW`（64 位发送方也是 32 位句柄）。11-20 之前按 `dwData` 当动词读，所以永远解析错。
- P0 实测（22:58）：杀 explorer 后顶栏立刻多出 Steam / Wallpaper Engine / QQ / 微信×2 ——`announce()` 让应用真的重发了图标。**这不是缓存**：explorer 在时同一位置只有系统图标，没有第三方图标。
- 所以 P1 不再是"从零做托盘"，只剩补齐与验证。

**剩余工作**：
- **点击/右键转发**：P0 只验证了"显示"，没验证"点了能弹应用菜单"。这是 P1 唯一的高风险项，需真人点一次（`wParam = (event << 16) | (id & 0xFFFF)`、`lParam = MAKELPARAM(cursor)`，version ≥ 4 的协议）。
- `NIM_SETVERSION` v4 全路径核对（版本 < 4 时 `wParam = id`、`lParam = event`）。
- `NIM_DELETE` 后无残影；`NIF_GUID` 身份的图标（同一 `(hWnd,uID)` 重注册时不能重复）。
- 多显示器 / 高 DPI 下的图标尺寸与命中区域；图标缓存失效时的重取。
- UWP 的 XAML 托盘（`SystemTrayIcon`）是否走同一通道——本机没有 UWP 托盘样本，需找一个（如系统"安全删除硬件"或 Store 应用）。

**验收**：
- 无 explorer 状态下，QQ / 微信 / 输入法图标出现且**点击能弹出原生菜单**（右键同样）；
- `NIM_DELETE` 后图标消失，无残影；
- 托盘面板展开/收起不影响 Dock 帧率（连续 100 次开关，无掉帧）。

**风险**：Win11 的 XAML 托盘（`SystemTrayIcon`）与经典 `Shell_NotifyIcon` 走不同通道，UWP 应用的图标可能拿不到。若如此，记入 `AGENTS.md` §2.1。

---

## P2 热键与窗口切换层

**要做**：
- `WH_KEYBOARD_LL` 钩子（项目唯一允许的钩子），拦截 `Alt+Tab` / `Alt+Shift+Tab` / `Win` / `Win+D` / `Win+E`。
- `Alt+Tab` UI：`EnumWindows` 取窗口列表 → `DwmRegisterThumbnail` 做实时预览 → 自绘面板；松开 `Alt` 提交焦点。
- `Win` 单击 vs 组合键判定：`Win` 按下后 250 ms 内无其它键且未抬起 → Launchpad（已有 `WM_APP+9`）；有组合键则放行。
- `Win+D`：遍历顶层窗口最小化 / 还原（记录原状态，第二次按还原）。
- 钩子回调必须**立即返回**（< 300 ms），耗时操作投递到 UI 线程；系统会摘掉超时的低级钩子。

**验收**：
- `Alt+Tab` 连按 100 次不丢焦点、不卡顿、缩略图不黑；
- `Win` 单击出 Launchpad，`Win+E` 出 Fileman，`Win+D` 两次回到原布局；
- 钩子存在时，普通打字无可感知延迟（用 InputTest 或记事本连打 500 字）。

**不做**：`Win+方向` 的 Snap 布局（见 `AGENTS.md` §2.1）。

---

## P2.5 智能搜索（Spotlight 进化版，`Win+S`）

**定位**：不是"开始菜单搜索"的复刻，而是**唯一入口**——应用、文件、文件内容、设置、窗口、系统动作、计算、剪贴板全在一个面板里。用户原话："苹果的 spotlight，然后进化版，可以搜一些难找的东西。"

**交互**：`Win+S` 打开（P2 的热键层分发）→ 输入即搜 → `↑↓` 选择 → `Enter` 执行 → `Esc` 关闭。结果按类型分组（应用 / 文件 / 设置 / 动作 / 计算），每组最多 5 条。

**检索目标（"难找的东西"）**：
- 深层路径里的文件、隐藏文件（可选）；
- 控制面板项（`shell:::{CLSID}`）与设置页（`ms-settings:` 各页）；
- 计划任务、服务、环境变量、启动项；
- 最近打开文档（`%APPDATA%\Microsoft\Windows\Recent`）；
- 拼音首字母与常见别名（`wx` → 微信、`jsq` → 计算器）。

**索引架构（不要自己造全文引擎）**：

| 数据源 | 做法 |
|---|---|
| 应用 | 开始菜单快捷方式 + `HKCU\...\App Paths` + UWP 的 `AppxManifest`（等价 `Get-StartApps`） |
| 文件 / 文件夹 | NTFS **USN Journal**：`FSCTL_ENUM_USN_DATA` 全量建库 + `FSCTL_READ_USN_JOURNAL` 增量；只索引本地 NTFS 卷 |
| 文件内容 | **复用 Windows Search**（`ISearchQueryHelper` / OLE DB `Search.CollatorDSO`）；系统索引关闭时降级为"仅文件名" |
| 设置 | `ms-settings:` 页面表 + 控制面板 CLSID 表（静态数据，内置） |
| 系统动作 | 关机/重启/锁屏/睡眠、静音、Wi-Fi/蓝牙开关（走已有 `radios`/`power` 模块） |
| 计算 | 输入即算（`2^10`、`100usd`、`3km+200m`）；汇率可选联网，默认关 |
| 剪贴板 | `AddClipboardFormatListener` 存最近 50 条，替代原计划的 `Win+V` 浮层 |
| 窗口 | `EnumWindows` 标题匹配，等于"文字版 Alt+Tab" |

**存储与性能预算**：
- 索引条目用前缀共享 + 定长记录落盘、`mmap` 读取；**100 万条 < 80 MB**；
- 冷启动扫全盘 USN < 3 s（后台线程，不阻塞 UI）；
- `Win+S` 到可输入 < 80 ms；输入 3 字符到出首屏 < 50 ms；
- 排序 = fzf 式模糊分 + 使用频率加成（记 `%APPDATA%\Winova\usage.json`，不联网）。

**里程碑**：
- **M1（5–7 天）**：应用 + 计算 + 设置 + 窗口 + 系统动作，无索引（直接扫开始菜单，秒级）。
- **M2（约 2 周）**：USN 索引 + 文件/文件夹 + 拼音首字母。
- **M3（3–5 天）**：Windows Search 内容检索。
- **M4（可选）**：剪贴板历史、别名表、语义排序。

**不做**：联网知识问答（那是助手的事）、云端索引、解析 Everything 的索引文件、引入第三方搜索 DLL。

**风险**：读其他卷的 USN 需要管理员权限（非管理员只索引用户目录）；网络盘/ReFS 不支持；Windows Search 服务可能被用户关掉。

---

## P3 workarea + `Progman` / `WorkerW`

**状态：3.1 与 3.2 已完成（2026-11-26），只剩长稳项（休眠唤醒、拔插副屏）待真人验。**

**3.1 workarea（已做，`muelle_shell::work_area`）**
- 实测结论（2026-11-26）：`SHAppBarMessage` 在 explorer 死后**仍然返回 TRUE**（AppBar 服务不是 explorer 实现的），但没人把 reservation 翻成新 workarea —— 前提是杀进程前那个值还留在系统里。
- `SPI_SETWORKAREA` 在无 explorer 时**可用**（实测写 60..900 生效并读回）。所以做法是：
  - explorer 在 → `WorkArea::forget()`，一个字节都不写（两个写者会互相覆盖）；
  - explorer 不在 → `WorkArea::reserve(monitor, 菜单栏高度, dock 条高度)`，值不变就不写（每次写都会广播 `WM_SETTINGCHANGE`）；
  - 退出（`WM_DESTROY`）→ `release(monitor)` 把整屏还回去，否则最大化窗口会永远停在一条不存在的 dock 上。
- 菜单栏高度用 `GetWindowRect(WinovaMenuBar).bottom` 现读，不写常量（关掉菜单栏 / 换缩放都正确）；dock 条高度沿用 `strip`（auto-hide 时为 0）。
- 显示器变化：`WM_DISPLAYCHANGE` 单独一支，先 `fit_to_screen()` 再走刷新定时器。

**3.1 实测（硬判据）**
| 场景 | 结果 |
|---|---|
| explorer 在 | workarea `[0,28,1920,997]`，最大化窗口客户区底边 997 |
| explorer 不在 + 外壳重启 | 先把 workarea 重置成 `[0,0,1920,1080]`，重启外壳后自动回到 `[0,28,1920,997]` |
| 无 explorer 时优雅退出 | workarea 回到 `[0,0,1920,1080]`（release 生效） |
| 探针 | `G:/Coding/tmp/p3-probe.py <tag>`（自建重叠窗口 + `SW_MAXIMIZE`，不模拟输入） |

**3.2 `Progman` / `WorkerW` 兼容层（已做）**
- 早就自建（`muelle_shell::desktop_host`），`0x052C` 收消息计数、`WallpaperEngineParent` prop 只读不改。
- 本轮补 `DesktopHost::fit_to_screen()`：`WM_DISPLAYCHANGE` 时把 `Progman` + `WorkerW` 一起改到新的虚拟屏尺寸。WPE 的子窗口是相对“认领时那个父窗口”调整的，父窗口停在旧尺寸就会留下黑边或缩小。
- 实测：1920×1080 → 1600×900 → 1920×1080，`Progman` 跟着变 `(0,0,1600,900)` → `(0,0,1920,1080)`，两次截图壁纸都铺满、无黑边，Dock/菜单栏正常。
- 探针：`G:/Coding/tmp/p3-mode.py`（`CDS_TEST` 先试探，`finally` 里恢复原模式，最后 `CDS_RESET` 兜底）。

**剩余（只能真人/长时间）**：休眠唤醒后壁纸是否还在；拔副屏再插回；全屏游戏返回；WPE 自己重启后能否重新挂上。

---

## P4 通知中心

**状态：方案 A 已落地（2026-11-26），不需要 MSIX 身份包。**

**spike 结论（推翻原先的判断）**：裸 exe（未打包）调用
`UserNotificationListener::Current().GetAccessStatus()` 在本机返回 **Allowed**，
`GetNotificationsAsync(Toast)` 直接返回 30 条真实通知（应用名 / 标题 / 正文 / 时间）。
所以"必须打包身份 + capability"不成立——至少在用户已经授权过的机器上不成立。
`RequestAccessAsync` 仍保留（`--notify-request`），因为全新机器可能返回 Unspecified。

**实现**
- `muelle_shell::notifications`：`access()` / `request_access()` / `list()` / `remove(id)`。
  未授权时 API **静默返回空列表**，因此 `list()` 先查 `access()`，绝不把"没有权限"当成"没有通知"。
- `apps/dock/src/notification_panel.rs`（窗口类 `WinovaNotifications`）：菜单栏时钟打开，
  连续玻璃卡片、最多 5 条、每条「应用 + 相对时间 / 标题 / 正文」。
  点一条 = 从系统中心删除（`RemoveNotification`，不会下次又冒出来）；右上「全部清除」；
  底部进 `ms-settings:notifications`。
- `Action::Notifications` 原来发 `Win+N` 合成按键（无 explorer 时无效），现在改为开自己的卡片。
- 诊断命令：`--notify-probe`（权限 + 列表）、`--notify-request`、`--notify-clear`。

**实测（2026-11-26）**
| 项 | 结果 |
|---|---|
| 裸 exe 读通知 | `acceso: Allowed`，30 条，含 WorkBuddy / 安全中心 / NVIDIA |
| 面板渲染 | 300→330 pt 卡片，标题「通知」、「全部清除」、5 条、底部「通知设置」 |
| 打开方式 | `PostMessage(WinovaNotifications, WM_APP+77, anchor_x)`；菜单栏时钟走同一入口 |

**限制**：点击通知不能激活原应用（WinRT 只给数据，不给 activation API）；需要时用 AUMID 反查窗口再 `SetForegroundWindow`。
**未做**：`NotificationChanged` 事件（现在只在卡片打开时每 1.2 s 读一次，开着才读）。

## P5 文件与 shell 调用接管

**状态：已完成（2026-11-26），`HKCU\Software\Classes` 主方案 + Fileman 参数解析。**

**做法（`muelle_shell::file_assoc`）**
- 写 `HKCU\Software\Classes\Folder\shell\open\command` 与 `Directory\shell\open\command` → `"winova-fileman.exe" "%1"`。用户级覆盖 HKCR，不需要管理员。
- **两个类都写**：`Folder` 覆盖目录/驱动器/虚拟文件夹，`Directory` 是更具体的类，存在时优先。
- 安装前把两个 verb 的原值存进 `%LOCALAPPDATA%\Winova\assoc-original.json`（`null` = 原本没有）；`--restore-assoc` 按备份写回，原本没有的直接删键，等于恢复 HKCR 机器值。
- 命令：`--install-assoc` / `--restore-assoc` / `--assoc-status`；`--restore-shell` 顺带调用 `restore()`，一条命令把机器还回去。

**实测（2026-11-26）**
| 场景 | 结果 |
|---|---|
| 安装后 `HKCR\Folder\shell\open\command` | `"…\winova-fileman.exe" "%1"`（HKCU 正确覆盖机器值） |
| `ShellExecuteW("open", "G:\…\folder test")` | 弹出 `MuelleFileman` 窗口（**不是** Explorer） |
| `winova-fileman.exe /select,"…\sample.txt"` | 打开父目录并选中该文件（底栏「1 个项目 1 已选」） |
| `winova-fileman.exe "shell:::{20D04FE0-…}"` | 不建空窗口，`ShellExecute` 交回系统（This PC 由系统打开） |
| `--restore-assoc` | HKCU 键删除，`--assoc-status` 回到 `folder=None / nuestro=false` |

**已知限制**
- `cmd /c start .` 仍然拉起 Explorer：cmd 对目录有专门处理（走 `explore` verb），不读 `open`。真人双击、地址栏、`Win+R` 走 `ShellExecute`，已被接管。
- 虚拟文件夹（`::{CLSID}`）保留系统行为：它们走各自 CLSID 的 verb，不经 `Folder\shell\open`，所以没被抢。
- 关联指向部署目录（`target\release`），换目录重建后要重新 `--install-assoc`。

**IFEO 接管 `explorer.exe /select,...`（2026-11-26 已实现，默认不装）**
- 为什么需要：`explorer.exe /select,<file>` 是直接 `CreateProcess`，不经过 `Folder` 的 verb，`HKCU\Software\Classes` 拦不到；唯一入口是 `Image File Execution Options` 的 `Debugger`。
- 命令：`--install-ifeo`（写 `HKLM\...\Image File Execution Options\explorer.exe` 的 `Debugger`，原值备份到 `ifeo-original.json`）、`--restore-ifeo`、`--ifeo-status`；`--restore-shell` 顺带还原它。写 HKLM 需要管理员，普通权限下返回明确的 `Denied` 错误，不会写一半。
- Fileman 已兼容 debugger 形态的参数：Windows 会以 `"<fileman>" "<explorer.exe>" <原参数…>` 调用，`debugger_arguments()` 丢掉开头的 image 路径（4 个单测覆盖）。
- **没有自动安装，原因是它没有"放行"**：装上之后机器上任何 `CreateProcess("explorer.exe")` 都会变成启动 fileman，包括用户真想打开资源管理器的时候。实测把 `explorer.exe` 复制成别的名字运行会**立刻退出**（Explorer 检测到已有 shell 实例就把命令行转交过去），所以"改名副本放行"这条路不通。放行需要 `NtCreateUserProcess` 级绕过，成本高且无法在当前权限下实测。
- 因此它归**接管模式**：那时 explorer 本来就不该起来，这正是想要的。并存阶段继续用 `Folder\shell\open`（双击与 `ShellExecute` 已全接管）。
- 装之前必须知道：`HKLM` 写错会让 Explorer 无法启动；回滚是 `winova.exe --restore-ifeo`（管理员）或 `--restore-shell`。

---

## P6 正式切 shell + 回退

**状态：安全网已完成（2026-11-26）；真实切 shell 未执行，等用户点头。**

三步走，不可跳级：**并存**（现状）→ **影子**（本阶段已做，可随时开关）→ **接管**（改 `Winlogon\Shell`，只跑过一次临时验证）。

**已实现**
| 能力 | 实现 | 命令 |
|---|---|---|
| 影子模式 | `muelle_shell::shadow`：守护进程每 5 s 查一次 `explorer.exe`，出现就记录「谁拉起的」并结束它，记录写 `%LOCALAPPDATA%\Winova\shadow.log`（`时间 pid parent_pid (进程名)`） | `--shadow on\|off\|status` |
| 崩溃计数 | `muelle_shell::boot_guard`：`boot.json` 的 `attempts` 每次启动 +1，窗口稳定 20 s 后清零 | 自动 |
| 连续 3 次失败回退 | `--guard-shell` 启动先查 `attempts >= 3`，成立就**不等待**直接写回 explorer 并启动，同时清零 | 自动 |
| 启动即恢复 | 原 `UserNotificationListener` 无关：`--guard-shell` 在 15 s 内没看到 dock 窗口就交还 shell；`--guard` 在 dock 退出/连续挂死 4 次后恢复任务栏 | 自动 |
| 一条命令回滚 | `--restore-shell` 恢复 `Winlogon\Shell`、清 guard 自启、**并恢复文件夹关联**；`--install-shell` 前把原值写入 `shell-original.json` | `--restore-shell` |

**实测（2026-11-26）**
- 影子模式：开启后启动外壳，守护在 5 s 内结束了当时的 explorer，日志记为 `svchost.exe` 拉起；再从 `cmd` 拉起一次，同样被杀并记录。关闭后 explorer 正常常驻。
- 崩溃回退：`boot.json` 写 `attempts=3` + `WINOVA_SHELL_GUARD_DRY_RUN=1`，`--guard-shell` 立刻打印「3 arranques fallidos seguidos; se devuelve el shell sin esperar」，不再等 90 s。
- 计数归零：正常启动 `attempts=1`，20 s 后变 `0`。
- **修掉一个会锁死用户的 bug**：`--install-shell` 在无管理员时 HKLM 写失败只报告不致命，但 `--restore-shell` 却因为 HKLM 还原失败**整体中止**，导致 HKCU 一直指着 Winova、普通权限无法撤销。现在 HKLM 失败只要能确认值本来就和备份一致就继续还原 HKCU 并删备份。

**没做（需要你同意才做）**
- 真正改写 `HKLM\...\Winlogon\Shell`（需要管理员）。目前只验证了 HKCU 分支，验证完立刻 `--restore-shell` 还原。
- 备份形式用 JSON（`shell-original.json`）而不是 `.reg` 导出：还原只需要两个值，JSON 更精确，且 `restore` 直接消费它。

**黑屏自救（写进文档给人看）**：`Ctrl+Shift+Esc` → 文件 → 运行新任务 → `winova.exe --restore-shell`；安全模式下同样可用（`--guard-shell` 也会在 3 次失败后自动做这件事）。

---

## P7 两档：稳定档 / 完全注入档（2026-11-27 记入待办，**未开工**）

> 用户原话：分几档，稳定档，然后和完全注入档（效果好但不稳定）。
> 现状：只有稳定档。本节只登记范围与判据，**不排期、不动代码**。

### 为什么要分档

标题栏这块是当前唯一的死结。稳定档只写 DWM 属性（`caption.rs`：圆角 / 深色 / 标题栏色 / 边框色 / 文字色），并且只在窗口真有系统标题栏时才写。2026-11-27 本机实测：2 个可见顶层窗口 **2/2 被跳过**——WorkBuddy（Electron）非客户区顶边 0 px、Photoshop 2022 为 3 px，都远低于 23 px 的 `SM_CYCAPTION`。也就是说稳定档对现代应用**零效果**。

要做到真正的视觉统一，只能注入目标进程、在它的窗口里画标题栏。这与 `CLAUDE.md` 红线「唯一允许的钩子是 `WH_KEYBOARD_LL`」直接冲突，所以不能替换红线，只能并列成第二档。

### 两档的定义

| 档 | 机制 | 覆盖范围 | 稳定性 |
|---|---|---|---|
| **稳定档**（默认，现状） | 只写 DWM 属性；单进程；无注入 | 仅原生 Win32 窗口 | 高。任何情况下不会连累他人进程 |
| **完全注入档**（未实现） | `SetWindowsHookEx` 把 DLL 注入目标进程，自绘标题栏（红绿灯 / 圆角 / 阴影 / 明暗跟随） | 全部顶层窗口，含 Electron / Chromium / GTK | 低。见下方风险清单 |

### 完全注入档必须满足的边界（实现前写死）

1. **默认关**，配置文件切换，切换后需要重启相关进程才生效。
2. **一键退回稳定档**：注入 DLL 崩溃不能拖住宿主 app。DLL 内部所有入口包 SEH，任何异常直接卸掉自己、保留原窗口外观。
3. **排除列表**：游戏 / 反作弊 / 启动器一律不注入。判据不能只看进程名，要看目录、引擎窗口类、anti-cheat 文件、独占全屏。用户可手工追加。
4. **不碰原窗口行为**：不改窗口样式位、不拦截 `WM_NCCALCSIZE` 的返回值以外的消息、不接管拖动与按钮命中测试。
5. **两套位宽**：32 位与 64 位各一份 DLL，注入前按目标进程位宽选择。
6. **不做菜单 / 对话框**：第一版只做标题栏，避免面积扩大。

### 已知风险（写在这里防止实现时低估）

- **杀软误报**：注入行为在启发式里等价于恶意软件。WacOS 自己的 release 都有 1/66 的 AI 启发式报警。
- **反作弊**：任何注入到游戏的 DLL 都会被视为作弊，账号风险由用户承担——所以只能靠排除列表躲，不能靠声明。
- **UIPI**：非提权进程注入不进管理员窗口，会出现"有的窗口有标题栏、有的没有"的混合状态。
- **Hook 槽位有限**：Windows 对全局 hook 有数量限制，多个注入型软件共存会互相挤掉。WacOS 的做法是用一个固定的极小 loader DLL 承接 `SetWindowsHookEx`，再 `LoadLibrary` 真正的实现，这样更新实现不占新槽位。
- **内存**：DLL 在每个被注入进程里都有一份，等于给每个 app 加几十 MB。这与"1+1<1"的立项依据正面冲突，必须实测后写进 `资源预算`。

### 可以读、不能抄

`renzyxx/WacOS` 有完整实现（`src/janelas`：固定 loader `gancho.cpp` + `macjanela.cpp`；`src/titulos` 是只装标题栏不装外壳的独立版）。它声明 **source-available，不是开源**，LICENSE 明确禁止把代码或部分代码搬进别的项目。**只允许读思路、不允许复制代码**；真要移植必须先开 issue 取得作者书面许可。

---

## 资源预算（立项依据）

测法：`scripts/perf-probe.ps1 -Seconds 45`（只采样，不动系统），同一时刻取两侧全部进程的 working set / private / CPU 增量。本机 12 逻辑核、1920×1080。

| 指标 | explorer 基线 | Winova | 结论 |
|---|---|---|---|
| 内存 WS（并存，2026-11-26 12:15 / 12:27 两次） | **1037.5–1048.6 MB** —— explorer 558.6–569.1（2 个实例）+ SearchHost 167.9 + StartMenu 179.4 + ShellExperience 131.5 | **22.6–23.9 MB** —— winova 18.8 + guard 0.68 | 支持立项 |
| 内存 private（同上） | 698.3–699.6 MB | 120.7–126.1 MB | 支持立项 |
| 空闲 CPU（45 s 窗口） | 4 个进程都报 0 ms/min | 0 ms/min（启动初始化约 1.36 s CPU，之后 `WaitMessage` 阻塞，不绘制） | 两侧空闲都近似 0，要区分得换 10 分钟窗口或带操作采样 |
| 冷启动到可用 | 待测 | 待测 | 需要给外壳加启动时间戳再测 |
| `Alt+Tab` 到焦点切换 | — | 待测 | 需先自研切换器，且只能真人按键 |

**上一轮 P0 快照（2026-11-25 22:58，供对照）**：explorer 433 + SearchHost 134 + StartMenu 150 + ShellExperience 109 ≈ 826 MB；winova 28.3 MB WS / 161.9 MB private。今天 explorer 侧涨到 1048 MB，主要是多了一个 explorer 实例（569 MB 含两个），不是 Winova 导致的。

**不公平项必须写进任何对外宣传**：Winova 现在还没有开始菜单、搜索、通知中心，功能面小；D2D/DComp 的 GPU 显存不计入 working set；并存时两侧同时占内存，只有真切 shell 后 explorer 那 1 GB 才真正消失。

**如果后续采样发现 Winova 并不比 explorer 省资源，这个项目就应当停在"美化外壳"定位，不要切 shell。** 这是用户给的前提，写在这里防止后面自我说服。

---

## P8 生态与扩展平台（2026-11-30 记入待办，**未开工**）

> 用户原话："生态也不应该完全交给我自己来开发，这样贡献的人会很少…生态丰富了，别人才想用。"
> 范围契约见 `AGENTS.md` §2.4。本节只定范围与判据，**不排期、不动代码**。

### 为什么现在登记、现在不动

扩展契约最贵的地方是"改"，不是"写"：一旦有第三方按旧 ABI 写了 widget，任何破坏性变更都会砸在别人头上。所以**契约必须先冻结，实现可以晚**。同期优先做完"只有 1"的最后一公里（见下节"顺序建议"）。

### 三层分工

| 层 | 谁做 | 例子 |
|---|---|---|
| 主进程（不可扩展） | 官方 | 桌面宿主、Dock、菜单栏、合成、热键、托盘、搜索索引 |
| 官方扩展（独立进程，开源） | 官方 | AI 助手、媒体、系统占用、天气、日历 |
| 社区扩展（独立进程，manifest 声明） | 社区 | 预览、便签、行情、CI 状态、桌面宠物…… |

### 里程碑

- **E0 契约冻结**：manifest 字段、IPC 命令集、permissions 枚举、ABI 版本规则。只写文档 + 一个 Python 假扩展跑通注册与心跳，不碰 Rust。
- **E1 扩展宿主**：`winova-ext.exe` 加载 manifest → 命名管道握手 → widget 声明尺寸 → 主进程分配一块共享纹理 → 扩展写像素。崩溃/超时只影响自己那块。
- **E2 官方 AI 扩展**（第一个真实负载，用来验证契约够不够用）：独立进程，可用 WebView2，主进程不引入任何新依赖。
- **E3 注册表与安装**：`index.json` + `--ext-install/--ext-remove/--ext-list`；未签名明确告知；卸载不留残留。
- **E4 文档与样例**：一份 30 行能跑起来的示例扩展（含 manifest、渲染、命令），这是决定有没有人写东西的唯一因素。

### 验收判据（E1 最小集）

| 项 | 判据 |
|---|---|
| 崩溃隔离 | `TerminateProcess` 扩展 → 那块 widget 出占位与"重试"，主进程 CPU/帧率无变化，桌面不闪 |
| 帧率 | 一个 60 fps 动画 widget + 一个静态 widget，Dock 拖动不掉帧 |
| 内存 | 主进程 private 不因加载扩展增长超过 4 MB（只有共享纹理句柄） |
| 超时 | 扩展 5 s 不响应心跳 → 杀掉并标记"已停用"，不无限重启 |
| 契约 | 换一个完全独立实现的假扩展，主进程无需改动即可加载 |

### 明确不做

- 应用商店 / 账号体系 / 云端分发（不做服务器，只做一个 GitHub index）。
- 扩展可以改主进程 UI 布局（只能占自己那块矩形，不能移动 Dock）。
- 扩展读取其他进程内存 / 注入（与 §5 红线一致）。

## 未排期（方向已定，2026-11-28 记入）

### 夜间模式（自研，待选型）

**不做成调用系统 Night light。** 微软那个实现有六处硬伤，逐条记在这里，避免以后有人图省事去调系统接口：

1. 它是 DWM 合成后对整帧做 RGB 增益缩放，不是白点变换。中间调与肤色一起偏。
2. 只有 0–100 强度，无法指定色温（没法直接说 3000K）。
3. 与 ICC 色彩配置、HDR 叠加，广色域或 HDR 下部分驱动直接失效。
4. 全局一个开关，不能按显示器分别设置。
5. 调度依赖地理位置与日出日落，断网或跨时区时不更新。
6. D3D 全屏独占的程序会绕过它。

**候选技术路径（待验证，不是结论）**：`MagSetFullscreenColorEffect`（放大镜 API 的 5×5 颜色矩阵）可以对全屏做真实矩阵运算，比增益准确。已知限制：走放大镜通道，独占全屏与部分硬件加速内容可能覆盖不到；需要签名与固定安装位置。另需确认它对 HDR 管线的影响、以及是否与 DWM 的合成顺序冲突。

**状态：未开工。选型前不写代码。**

### P2.5 M2 文件名索引服务（选型已定，未开工）

底层取数用 `usn-journal-rs` 0.5.0（MIT，`windows` 0.62 与项目版本一致，零额外编译成本），它只负责 MFT 枚举与 USN 增量；索引结构与搜索算法自研。

已确认的三处可调点，其余不改：
- `journal/defaults.rs` 的 `DEFAULT_BUFFER_BYTES = 64 KiB` 对 MFT 枚举偏小（单条约 60–120 字节，64 KiB 只装 600–1000 条），调用侧传 1–4 MiB，需 A/B 实测后再定值。
- `path/resolver.rs` 默认 4096 条目录缓存不够，我们不用它的 resolver，枚举时自建 parent FRN → 路径表。
- 不给 MFT 枚举加多线程：那是顺序 IO，多线程只会打乱预读。

架构：`winova-index.exe` + 计划任务（不是 Windows 服务）+ 命名管道。索引纯内存不落盘。三个卷全索引，设置里可逐卷取消。

代价与可逆性写在 `docs/COSTS.md`。

### 文件正文搜索（明确不自研）

正文依赖 IFilter 生态（DOCX 解压读 XML、PDF 还原字体编码、XLSX 展开共享字符串表），重造等于重写几十个格式解析器。需要按内容找文件时调用 Windows Search 的接口，不自建倒排索引。

---

## 明确不做（与 `AGENTS.md` §2.1 同步）

系统开始菜单（Launchpad 替代）、系统搜索界面（自研智能搜索替代）、Snap 布局、虚拟桌面、Jump List、`ITaskbarList3` 三件套、Aero Peek、Widgets、`Win+X`、每屏任务栏。
