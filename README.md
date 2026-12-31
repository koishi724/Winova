# Winova（新窗）

<p align="center">
  <img src="docs/assets/readme-hero.png" alt="Winova — 原生 Rust Windows 11 桌面外壳" width="100%">
</p>

**一个原生 Rust 编写的 Windows 11 桌面外壳与关联系统服务替代方案**——不是任务栏美化皮肤、不是 Explorer 注入补丁，而是一套面向日常与办公的高响应、低占用桌面环境。

> 目标形态：登录后由 Winova 体系直接接管桌面与外壳服务，`explorer.exe` 默认不驻留；总内存占用低于被替代掉的 Windows 原生外壳服务组合，且空闲时 CPU 接近 0%。

---

## 核心体验一览

<p align="center">
  <img src="docs/assets/readme-features.png" alt="Winova 核心体验：顶部灵动岛、智能搜索、开放扩展契约" width="100%">
</p>

- **Dock + 顶部菜单栏 + 桌面图标层**：纯 Direct2D + DirectComposition 原生渲染，支持实时毛玻璃 / 深浅色主题、图标放大、窗口预览、Genie 最小化、托盘宿主、独立时区显示时钟、兼容 Wallpaper Engine（自建 `Progman` / `WorkerW` 层）与内置壁纸渲染。
- **顶部灵动岛（Dynamic Island）**：纯不透明高对比胶囊形态，聚合音乐播放控制、AI 编码工具运行状态（Claude Code / Codex / Antigravity / OpenCode / WorkBuddy）、手机来电提醒与短信验证码一键复制。
- **寻访（`winova-fileman.exe`）**：替代资源管理器文件窗口，支持连体标签栏、地址栏命令输入（如直接输入 `powershell`）、重命名自动选中主文件名、完整操作撤销栈（`Ctrl+Z` / 右键撤销）、压缩包浏览、独立进程崩溃隔离。
- **智能搜索（`Win + S`）与 NTFS 极速索引（`winova-index.exe`）**：基于 NTFS MFT / USN Journal 增量索引，毫秒级检索应用、全盘文件、剪贴板历史、自然语言过滤与计算换算；安装时可选停用 Windows 原生索引（`WSearch`）以避免双份索引占用（卸载自动还原）。
- **桌面小组件与控制中心**：内置天气（默认接入 **Open-Meteo** 免密钥即用，亦兼容自定义和风天气凭据）、纯白表盘时钟、日历、系统占用环、音乐、蓝牙设备电量、屏幕使用时间；支持深色 / 浅色 / 实时毛玻璃三种风格一键切换与自定义控制中心布局。
- **按需扩展与手机轻互通（关闭即 0 进程 / 0 MB）**：
  - `winova-bt.exe`：原生蓝牙 HFP / MAP / PBAP / BLE ANCS 免手机 App 来电与短信验证码互通。
  - `winova-drop.exe`：局域网二维码直连文件闪传与剪贴板互通。
  - `winova-ai.exe`：可选 AI 办公助手（文件智能整理、发票解析、剪贴板速处理）。
- **独立进程扩展系统（ABI v1）**：支持任意语言（Python / Node.js / Rust / Go / C#）通过命名管道 + 共享内存编写桌面小组件，Win32 Job Object 资源限制与崩溃隔离，详见 [扩展开发 5 分钟上手指南](docs/extension-quickstart.md)。

---

## 多进程隔离架构

<p align="center">
  <img src="docs/assets/readme-architecture.png" alt="Winova 多进程隔离架构图" width="100%">
</p>

---

## 坦诚的功能取舍（上手前必读）

Winova 是**替代外壳**，而非在 `explorer.exe` 上打补丁。在安装前请知悉以下明确放弃的 Windows 原生特性（详见 [AGENTS.md](AGENTS.md) §2）：

| 放弃的原生能力 | 现有替代或现状 |
|---|---|
| 系统开始菜单 / 系统搜索框 | 启动台（`Win`）+ 智能搜索（`Win + S`） |
| 虚拟桌面（`Win + Tab`）、Aero Snap 布局（`Win + Z`） | 不实现 |
| 任务栏 Jump List 与 `ITaskbarList3` 进度条/覆盖角标 | Dock 自绘右键菜单（第三方应用进度条不会显示在 Dock 图标上） |
| 全屏独占游戏期间弹出音量浮层 | 全屏期间静默调音，不打断全屏与 VRR |

> **安全回滚承诺**：安装包自带可视化卸载向导，并在桌面默认提供「恢复 Windows 外壳」一键急救脚本。任何时候双击或卸载均可自动还原 `Winlogon\Shell`、IFEO、COM 宿主与 `WSearch` 服务并立即拉回 `explorer.exe`。

---

## 安装与使用

### 方式一：直接下载安装包
前往 [GitHub Releases](https://github.com/koishi724/Winova/releases) 下载 `Winova-<version>-x64-setup.exe` 双击运行：
1. 选择安装目录与需要接管的系统组件（含可选「停用 Windows 原生索引服务 WSearch」开关）。
2. 安装完成后重启电脑即可直接进入 Winova 桌面。

### 方式二：从源码构建

前置环境：Windows 11 x64、Rust 工具链（见 `rust-toolchain.toml`）、Node.js（仅构建设置页前端时使用）、Python 3（仅打包安装程序时使用）。

```powershell
# 1. 构建设置页前端
cd apps/settings
npm install
npm run build
cd ../..

# 2. 编译核心二进制
cargo build --release -p winova -p winova-fileman -p winova-index -p winova-settings -p winova-shellhost -p winova-ai -p winova-drop -p winova-bt

# 3. （可选）打包单文件可视化安装包
python packaging/build-release.py --target-dir .\target
```

### 开发与调试常用命令

```powershell
# 保留系统任务栏启动（适合开发调试）
$env:ADVUI_KEEP_TASKBAR="1"; .\target\release\winova.exe

# 恢复原生 Windows 外壳
.\target\release\winova.exe --restore-shell

# 扩展开发与管理
.\target\release\winova.exe --ext-scan .\examples\hello-widget
.\target\release\winova.exe --ext-dev .\examples\hello-widget 5
.\target\release\winova.exe --ext-install .\examples\hello-widget
.\target\release\winova.exe --ext-enable
```

---

## 写一个你的第一个扩展

第三方扩展运行在独立进程并通过 JSON 命名管道与共享内存渲染，**不受 AGPL-3.0 传染约束**，可使用 MIT 或任意许可证。

- 快速上手：[docs/extension-quickstart.md](docs/extension-quickstart.md)
- 完整契约规范：[docs/extensions.md](docs/extensions.md)
- 零依赖 Python 示例：[examples/hello-widget/](examples/hello-widget/)

---

## 文档导航

- [AGENTS.md](AGENTS.md) — 项目定位、范围取舍与架构硬约束
- [docs/extension-quickstart.md](docs/extension-quickstart.md) — 5 分钟编写并运行 Winova 扩展
- [docs/extensions.md](docs/extensions.md) — 扩展契约 v1、安全模型与审核机制
- [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md) — 第三方开源代码与素材来源归属
- [CONTRIBUTING.md](CONTRIBUTING.md) — 贡献指南与提交规范
- [SECURITY.md](SECURITY.md) — 安全边界说明与漏洞报告

---

## 许可证与致谢

Winova 基于 [Muelle 0.1.9](https://github.com/crafter-station/Muelle)（MIT）演进而来，整体以 **AGPL-3.0-or-later** 发布（见 [LICENSE](LICENSE)）；上游 MIT 声明保留在 [LICENSE-MUELLE](LICENSE-MUELLE)，所有第三方参考与开源素材许可详见 [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md)。
