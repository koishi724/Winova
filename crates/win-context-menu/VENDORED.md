# win-context-menu（vendored）

上游：<https://github.com/cignoir/win-context-menu>，从 crates.io 拉取 `0.1.4`（2026-03-19）。
许可证：**MIT OR Apache-2.0**，两份原文保留在本目录下。
vendor 日期：2026-11-20。

## 为什么 vendor 而不是加依赖

- 上游 0.1.4、单作者、发布时 0 star，没有经过真实场景验证。
- 我们需要改它的数据结构和 API 才能在自绘菜单里用。
- 只有 1000 行左右的有效代码，自己维护比跟版本便宜。

**不要**把它当外部依赖升级。所有改动只在本目录内。

## 本地改动

| # | 改动 | 原因 |
|---|---|---|
| 1 | `windows` 0.58 → 0.62（跟随工作区） | `QueryContextMenu` 改为返回 `HRESULT`（用 `.ok()`）；`TrackPopupMenu` 的 `nReserved` 变 `Option<i32>`；`GetMenuItemCount` 收 `Option<HMENU>` |
| 2 | 删除 `ffi` / `serde` / `tracing` feature 与 `src/ffi.rs` | 用不上，减少导出面 |
| 3 | **删除剪贴板注入**（`inject_clipboard_items` / `clipboard_has_files`） | 上游在背景菜单里硬编码插入一条**日文**「貼り付け(V)」，是明显的上游 bug；而且它绕过了 shell 真实的 Paste 可用状态。粘贴由菜单层自己实现 |
| 4 | `MenuItem` 新增 `label_raw` | 原来把 `&` 全部删掉，加速键信息丢失。自绘菜单需要知道哪个字符加下划线 |
| 5 | `MenuItem` 新增 `is_owner_draw` | `MFT_OWNERDRAW` 项在 HMENU 里没有文本，必须区别对待 |
| 6 | `enumerate()` 增加 `WINOVA_MENU_TRACE` 阶段打点 | 定位慢在哪一步：`get-menu` / `query` / `walk` |
| 7 | 重写 `lib.rs` 文档与导出 | 去掉 ffi 导出，补 vendored 说明 |

## 实测（2026-11-20，本机，release 未优化 debug 构建）

| 菜单 | get-menu | **query（QueryContextMenu）** | walk | 总计（冷 / 热） |
|---|---|---|---|---|
| 快捷方式 `A Monitor.lnk`（34 项） | 4.2 ms | **1656 ms** | 0.28 ms | 1670 / 341 ms |
| 图片 `DSC-9549-1.png`（53 项） | 5.0 ms | **686 ms** | 0.16 ms | 700 / 196 ms |
| 桌面空白（11 项） | 1.5 ms | **376 ms** | 0.06 ms | 381 / 90 ms |

结论：

1. **慢 100% 在 `QueryContextMenu`**，也就是第三方 shell 扩展（WinRAR、夸克、Adobe、WPS、火绒、NVIDIA …）在进程内初始化。我们自己的取接口和读 HMENU 加起来不到 6 ms。
2. **热态是冷态的四分之一到五分之一**。DLL 已在进程里之后，同一菜单只要 90–340 ms。所以「启动时预热一次」能直接砍掉最大那一块。
3. 本机 **0 个 owner-draw 项**，自绘菜单的兼容风险比预想的低。

## 已知问题 / TODO

1. **不导出图标**。`fMask` 里没有 `MIIM_BITMAP` / `MIIM_CHECKMARKS`，也没有 `SHGetFileInfo` 兜底。自绘菜单需要 `icon`。
2. **动态子菜单是空的**。「新建」子菜单由 `WM_INITMENUPOPUP` 现场填充，不显示菜单就永远拿不到。两条路：自己按 `ShellNew` 注册表实现新建（Files 项目的 `ShellNewMenuHelper` 是参考），或者这一类项回退系统菜单。
3. `GetCommandString` 用的是 `GCS_VERBA`（ANSI），非 ASCII 的 verb 会被截断，应换 `GCS_VERBW`。
4. `HiddenWindow::set_context_menu_handlers` 调用两次会泄漏前一个 `Box`。
5. 只接受文件系统路径。桌面壳项（回收站、此电脑）需要 `ShellItems::from_pidl` 之类的入口。
6. **没有超时、没有隔离**：`QueryContextMenu` 同步阻塞调用线程 1.6 秒（冷）。这是和 Files 的独立进程方案的唯一结构差异，也是"扩展卡死会拖住我们"的唯一来源。

## 用法

```rust
use win_context_menu::{init_com, ContextMenu, ShellItems};

let _com = init_com()?;                       // 每线程一次，STA
let items = ShellItems::from_path(r"C:\x.txt")?;
let menu = ContextMenu::new(items)?;
for item in menu.enumerate()? {               // 纯数据，不弹窗
    println!("{} {:?}", item.label_raw, item.command_string);
}
```

打开跟踪：`WINOVA_MENU_TRACE=1`，每次枚举会往 stderr 打一行阶段耗时。
