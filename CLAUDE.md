# CLAUDE.md — Winova 项目级上下文

Winova（新窗）是一个用**单个常驻 Rust 进程**替换 Windows 任务栏/开始菜单的外壳（Dock、顶部菜单栏、Launchpad、音量/媒体 HUD、托盘宿主）。仓库不是 git 仓库，权威文档是 **`HANDOFF.md`，动手前先完整读它**，再读 `HANDOFF-CONTEXT.md` §7/§11。

## 红线（12 条，违反会被骂）

1. **AI 不模拟鼠标/键盘输入。** 禁止 `SetCursorPos` / `mouse_event` / `SendInput` 去操作用户机器；验证交互只 `PostMessage` 给自家窗口或截图分析。2026-12-05 用户澄清：这条只约束 AI 操作，剪贴板队列按顺序连贴由软件发 Ctrl+V 是正当功能，不算违规。
2. **不劫持、不注入、不改别人进程内存、不 API Hook。** 唯一例外：`WH_KEYBOARD_LL`（用户已同意，不注入）。
3. **不轮询系统状态**；UI 线程不做 IO/缩略图解码；不做实时高斯模糊；常驻外壳不引入 webview（唯一例外：按需启动的 `apps/settings`）。现有 `SetTimer` 只用于动画/自隐藏，保持现状。
4. **工具只装 `G:/Coding`**（cargo home `G:/Coding/rust/.cargo`）。
5. **视觉参数不让用户拍板**：做成配置项，默认值自己定；视觉改动每一步出图。
6. **未明确确认前不改文件**；「先探讨」只讨论；「选了某个选项」不等于批准。
7. **清单没做完不打包。**
8. **审查清单 ≠ 授权删除**；`legacy/` 不许删，除非用户逐项点名。
9. **不装 glint / PowerToys / Everything**；能用开源轮子就用开源（许可必须允许修改与开源）。
10. **子代理不传第三方 `models.json` 里的自定义模型 id**；当前纯 API 计费，不传 `model` 即继承主模型。
11. **背景单层**：全屏/覆盖层只用一层真实模糊 / 纯色 / 蒙版，禁止叠加渐变光雾。
12. **不做壁纸层、桌面图标层**（用户用 Wallpaper Engine，不为 WPE 适配）。**2026-11-25 澄清**：若将来切掉 explorer，需自建 `Progman`/`WorkerW` 让 WPE 能挂壁纸——那属于壳层兼容，不是"做壁纸层"，见 `AGENTS.md` §2.2 / `docs/roadmap-solo-shell.md` P3。

## 构建 / 测试 / 重启

```bash
cd G:/CodeProject/AdvancedUI
df -h /g                          # 先看磁盘，G 满会 os error 112
cargo check -p winova             # 2.6 s：改代码时的类型闸门，日常就该用它
cargo test -p winova              # 46 通过（7 ignored）
cargo build --profile quick -p winova   # 9 s：要跑起来看效果用这一档
cargo build --release -p winova         # 31 s：交付、量性能用（ThinLTO）
taskkill //F //IM winova.exe      # 先杀 dock；guard 会恢复任务栏并退出
./target/quick/winova.exe         # 日常用 quick；交付验证才用 target/release
```

> **用户桌面上长期跑的是 `target\release\winova.exe`。** 改完代码只编 quick 就交给用户 = 用户开到的还是旧 release，会直接判"没修好"（2026-12-02 19:52 已经发生过一次）。交付前一律 `cargo build --release -p winova`，并核对 exe 时间戳晚于最后一次提交。

### 三档构建（2026-12-02 定，改前先看这节）

同一个改动在三个档位上差 10 倍，选错就是浪费小时：

| 档 | 命令 | 改一个文件的耗时 | 用途 |
|---|---|---|---|
| 类型闸门 | `cargo check -p winova` | **2.6 s** | 改代码时反复跑，只验类型/借用 |
| 日常 | `cargo build --profile quick -p winova` | **9 s** | 要截图、要手测、要看动画 |
| 交付 | `cargo build --release -p winova` | **31 s** | 交付、量帧率、判"卡不卡" |

- **`release` 已从 fat LTO 换成 `lto = "thin"` + `codegen-units = 16`**（2026-12-02 实测）。原来 `lto = true` + `codegen-units = 1` 改一行要 88 s：单线程重编整个 4.9 万行 `winova`，再跑全量 fat LTO。现在 31 s，全量 187 s → 124 s。代价只有体积 7.2 MB → 8.3 MB。
- **运行时差多少：看不出来。** 菜单面板（自定义绘制里最重的一条路径，玻璃模糊 + 文字排版 + DIB 上传）各档开 25 次取中位：fat 10.30 ms、thin 10.48 ms、thin+增量 10.47 ms、quick 10.68 ms；`presented` 11.85 / 12.07 / 11.80 / 12.19 ms。全在 4% 内，即噪声——这条路径由 Direct2D 和内存带宽主导，不靠 Rust 内联。**但这只证明了 UI 路径**；MFT 扫描、JSON 解析这类纯 CPU 路径没量过，所以"卡不卡"仍看 release。
- `quick` 定义在根 `Cargo.toml`：继承 release（`opt-level=3`），但 `lto = false`、`codegen-units = 16`、`incremental = true`，符号保留，视觉与 release 一致。
- `cargo check` 只要 2.6 s 说明前端一点不慢，**别为此拆 crate**（拆了 LTO 也照跑，每个 crate 还是各自编译）。
- **链接器保持 MSVC `link.exe`，不要换 lld**（2026-12-02 实测过 rust-lld）：quick 档 9.5 s vs 9.3 s、release 档 100.8 s vs 85 s，**没有收益甚至更慢**。慢的是 codegen/LTO，不是链接。
- 增量编译**按内容哈希**判断：只 `touch` 文件不改内容，rustc 会直接命中缓存（2.6 s），别拿这种测量当结论。
- `release` **不要开 `incremental = true`**：能到 23 s，但交付二进制会依赖本机构建历史，不可复现；省的 8 s 不值得。

- exe 在跑会锁构建（`os error 5`）。
- **磁盘满**：编译报 `os error 112` 不是代码错。先 `df -h /g`；可清 `target/debug/incremental`（可重建），不要删用户文件。
- Git Bash 会把 `/FI`、`/PID` 当路径：用 `//FI` 或 `export MSYS_NO_PATHCONV=1`。
- 构建「无输出 + 非零退出」先怀疑沙箱，关沙箱重试。
- 命令行入口见 `apps/dock/src/main.rs:63`：`--quit` / `--restore` / `--install-shell` / `--restore-shell` / `--autostart on|off` / `--guard`。

## 消息钩子（开发验证用）

| 目标窗口类名 | 消息 | 作用 |
|---|---|---|
| `WinovaWindow` | `0x8009`（`WM_APP+9`，`app.rs:139`） | 打开 Launchpad |
| `WinovaLaunchpad` | `0x802A`（`WM_APP+42`，`launchpad.rs:102`） | 关闭 Launchpad |
| `WinovaHud` | `0x8033`（`WM_APP+51`，`hud.rs:62`） | 读当前音量并显示 HUD |
| `WinovaHud` | `0x8034`（`WM_APP+52`，`hud.rs:63`） | 媒体变更通知 |

- 鼠标坐标在 **`lParam`**：`PostMessageW(hwnd, msg, 0, MAKELPARAM(x, y))`；写反会点 `(0,0)`。
- 菜单栏模拟点击会触发 `TrackMouseEvent`，真实指针不在栏上会立刻关面板（`HANDOFF.md` §10.8）。

## 验证纪律

- 说「完成/已打开」必须带**本次操作的硬判据**：进程 `StartTime`、窗口句柄、像素值、测试输出。禁止单独出现「完成/成功」。
- **未验证**必须单独列，不要混进「已完成」。
- 截图用 Pillow `ImageGrab` / `scripts/grab.py`（不碰鼠标）；像素分析用 Python + Pillow。
- 验收流程见 `.claude/skills/winova-verify/SKILL.md`。

## 子代理规则

- 当前是**纯 API 计费**，主/子代理同一模型（`deepseek-flash[1m]`），**可不传 `model`**；402/401 立即停，不要连续重试。
- **子代理自述不可信**：它说过「check 通过」也必须由主代理自己 `cargo check` / 跑测试复验（历史上漏过字段、参数个数不一致、路径被空格切开）。
- 每个子任务完成后重写 `.workbuddy/agent-status/<name>.md`（done / subtasks / artifacts / known_issues）；主代理靠 mtime + 状态文件轮询。
- 长任务后台跑并设 `max_turns`；验收用独立断言命令。

## 先读什么

0. **`AGENTS.md`**（范围与取舍：放弃哪些 Windows 功能、为什么、开源怎么说明）+ `docs/roadmap-solo-shell.md`（拿掉 explorer 的分阶段计划）。
1. `HANDOFF.md` 全部（§1 红线、§2 构建、§4 代码地图、§5 功能状态、§7 视觉、§9 测试、§10 坑、§14 第一小时）。
2. `HANDOFF-CONTEXT.md` §7（explorer 退出风险）、§11（前任犯过的错）。
3. 视觉改动：`.claude/skills/winova-visual/SKILL.md`；动 Explorer/注册表：`.claude/skills/winova-shell-ops/SKILL.md`。
