# 第三方代码

## Muelle

- 来源：https://github.com/crafter-station/Muelle
- 版本：0.1.9（main 分支，commit 7bf8425）
- 许可：MIT（全文见仓库根目录 `LICENSE-MUELLE`）
- 使用范围：`apps/`、`crates/`、`assets/`、`scripts/`、`packaging/`、`spikes/` 原样引入，作为 Winova 外壳的底座。
- 改动：本项目在其基础上修改。所有 MIT 版权声明保留；本项目整体以 AGPL-3.0-or-later 发布（根目录 `LICENSE`）。

### 已做的改动

- 产品改名为 **Winova（新窗）**：exe、窗口类/标题、配置目录（`%APPDATA%\Winova`）、注册表键、任务栏接管状态目录、设置页产品名与标识（`app.winova.settings`）。
- 新增中文界面：Dock 右键菜单、顶栏日期顺序、设置页；语言选择增加「中文」。
- 新增玻璃模式配置（`glass` = system/dark/light/solid，`glassOpacity` 20–100），Dock 与顶栏共用，设置页可调。
- 关闭上游自动更新：配置 v2 迁移时禁用 `checkUpdates/autoUpdate`；设置页手动检查停用；Tauri updater 无 endpoints，避免被替换回 Muelle。
- 开发期可通过环境变量 `ADVUI_KEEP_TASKBAR=1` 跳过接管 Windows 任务栏，便于截图和调试。
- workspace 许可改为 AGPL-3.0-or-later，上游 MIT 许可证全文保留在根目录 `LICENSE-MUELLE`。

## 托盘宿主协议（Cairo Desktop 参考）

- 来源：https://github.com/cairoshell/cairoshell（Apache-2.0）
- 使用范围：`crates/muelle-shell/src/tray.rs` 的 `NOTIFYICONDATAW` 解析方式与 32/64 位判定思路。只参考了结构与行为，没有复制代码。
- 实现差异：Cairo 用 C# 结构体 + P/Invoke；这里按字段偏移解析原始字节，先用 `IsWindow` 判断发送方的指针宽度（两个 `cbSize` 值在不同位宽下相同，单看大小无法区分），GUID 全零时退回 `uID` 身份。
- 协议本身未公开：`Shell_NotifyIconW` 通过 `WM_COPYDATA` 把结构体发给类名 `Shell_TrayWnd` 的窗口；只在 Explorer 不在时注册该窗口，否则会劫持所有应用的托盘图标。

## com-policy-config（声明移植）

- 来源：https://github.com/sidit77/com-policy-config
- 版本：0.6.0（MIT）
- 使用范围：`crates/policy-config` 的 `IPolicyConfig` 声明（CLSID/IID、vtable 顺序、参数类型）来自它的 `src/lib.rs`，移植到本工作区的 `windows` 0.62。
- 改动：只包了 `SetDefaultEndpoint`；`GetShareMode`/`SetShareMode` 的模式参数声明为 `*mut i32`，避免为一个不用的类型引入 WinRT `Devices.Custom`；其余槽位只占位。
- 理由：直接依赖会同时编进一整套 `windows` 0.61 绑定（约 +20s 构建、二进制变大），而这里只需要一个方法。

## BigSur-icon-theme（回收站圆状垃圾桶素材）

- 来源：https://github.com/yeyushengfan258/BigSur-icon-theme
- 许可：GPL-3.0-or-later（与本项目 AGPL-3.0-or-later 兼容）
- 使用范围：`src/places/scalable/user-trash.svg` 与 `user-trash-full.svg`，由 `scripts/bake-trash-icons.py` 栅格化并合成为 5 档水位图 `apps/dock/assets/trash-0.png` … `trash-4.png`，用于 Dock 与桌面回收站图标。

## MyPhone（原生蓝牙 HFP / MAP / PBAP 协议参考）

- 来源：https://github.com/BestOwl/MyPhone
- 许可：MIT（与本项目 AGPL-3.0-or-later 兼容）
- 使用范围：参考其 Windows 蓝牙 OBEX（MAP 短信接入 `0x1132`/`0x1133`、PBAP 电话簿 `0x112F`）与 HFP（`0x111F`）协议状态机设计，在 `apps/bt`（`winova-bt.exe`）中以纯 Rust + Win32/WinRT 原生重新实现，不引入 .NET 运行时。

## ancs（iOS Apple Notification Center Service 协议解析参考）

- 来源：https://github.com/ianmarmour/ancs
- 许可：MIT（与本项目 AGPL-3.0-or-later 兼容）
- 使用范围：参考其 BLE ANCS 服务/特征 UUID 常量与二进制事件/属性帧编解码结构，移植并集成至 `apps/bt/src/ancs.rs`。

## nekolink（Windows BLE ANCS iPhone 通知桥接参考）

- 来源：https://github.com/zheznanohana/nekolink
- 许可：MIT（与本项目 AGPL-3.0-or-later 兼容）
- 使用范围：参考其 Windows 10/11 BLE GATT ANCS 订阅与 iPhone 蓝牙配对「共享系统通知」引导流程，用于 `apps/bt/src/ancs.rs` 与设置页蓝牙配对引导。

## LobeHub Icons & Homarr Dashboard Icons（灵动岛 AI 单色矢量图标）

- 来源：https://github.com/lobehub/lobe-icons（MIT）、https://github.com/homarr-labs/dashboard-icons（MIT）
- 使用范围：提取 Claude、OpenAI (Codex)、Antigravity、OpenCode 单色矢量轮廓，烘焙为纯白透明底 64×64 预乘 BGRA 资产 `apps/dock/assets/symbols/ai_*_w.bin`，用于纯黑灵动岛状态显示。
