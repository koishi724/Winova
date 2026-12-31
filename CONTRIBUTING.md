# 贡献指南（Contributing to Winova）

欢迎为 Winova 提交 Bug 反馈、功能改进或社区扩展！在提交 PR 前，请先花 2 分钟阅读以下原则：

## 1. 先看范围契约
在动手写大功能前，请先查阅根目录的 [AGENTS.md](AGENTS.md)：
- **不把 `explorer.exe` 拉回来当后端**。
- **不引入常驻 WebView / Electron / .NET 运行时**（按需打开、关闭即 0 进程/0 MB 的工具窗口如设置页与安装程序除外）。
- **不进行进程注入或第三方进程 Hook**（唯一允许的全局钩子是 `WH_KEYBOARD_LL`）。
- **扩展与第三方小组件走独立进程契约**（详见 [docs/extensions.md](docs/extensions.md)），不直接写死进 `winova.exe` 主进程。

## 2. 提交前本地检查
```powershell
# 运行受影响 crate 的单元测试
cargo test -p winova -p winova-ext -p muelle-shell -p muelle-config

# 确保无新增 clippy 性能或 unwrap 警告
cargo clippy --workspace --all-targets
```

## 3. 第三方代码与素材
如果你引入了外部开源代码、协议参考或图标/音频素材：
1. 必须确认许可证与 **AGPL-3.0-or-later** 兼容（如 MIT / Apache-2.0 / BSD / CC0 / GPL-3.0）。
2. 在 [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md) 登记来源仓库、许可证与使用范围。

## 4. 提交社区扩展
如果你想分享自己写的 Winova 扩展，请先在本地通过静态扫描：
```powershell
winova.exe --ext-scan .\path\to\your-extension
```
并附上公开源码仓库链接与固定 commit。
