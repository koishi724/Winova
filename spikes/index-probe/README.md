# index-probe — 启动器索引可行性探针（独立 spike）

只读探针，**不接入产品**、不改主 workspace。用来验证 Winova 启动器索引路线
（`FSCTL_ENUM_USN_DATA` 全量 + `FSCTL_READ_USN_JOURNAL` 增量）在本机是否可行，
以及需要什么权限。

## 做什么

1. `CreateFileW("\\.\C:", GENERIC_READ, FILE_SHARE_READ|WRITE|DELETE, OPEN_EXISTING)`
2. `FSCTL_QUERY_USN_JOURNAL`：取 JournalID / FirstUsn / NextUsn 等
3. `FSCTL_ENUM_USN_DATA`：枚举 C: 的 MFT，统计条目数、文件/目录数、耗时、entries/s，
   并打印前 5 条文件名（按 `USN_RECORD_V2.FileNameOffset` 解 UTF-16LE）
4. `FSCTL_READ_USN_JOURNAL`：读取前重新 QUERY，从 `FirstUsn` 锚点开始、
   跟随返回的 `NextUsn` 游标追平尾部（或 512 轮上限），报告字节数、记录数、前 5 条
5. 记录进程工作集 / 峰值工作集
6. 输出 `result.json`（路径、条目数、耗时、Win32 错误码、HRESULT、样本）

不做的事：不读文件内容、不写被探测卷、不改注册表/Explorer、不提权。

## 依赖与许可

仅依赖 `windows = "=0.62.2"`（MIT OR Apache-2.0，与主项目一致）。
`Cargo.toml` 自带 `[workspace]`，因此不会加入主 workspace，也不会动主 `Cargo.lock`。

## 构建

在 `G:/CodeProject/AdvancedUI/spikes/index-probe` 下：

```bash
CARGO_TARGET_DIR=G:/Coding/tmp/index-probe-target cargo build --release --offline
```

（`--offline` 可用，因为 windows 0.62.2 及其传递依赖已在本机 cargo 缓存中。
去掉 `--offline` 也可以。）

二进制：
`G:/Coding/tmp/index-probe-target/release/index-probe.exe`

单元测试（不需要管理员权限，用合成 USN_RECORD_V2 校验偏移/UTF-16/对齐）：

```bash
CARGO_TARGET_DIR=G:/Coding/tmp/index-probe-target cargo test --offline
```

## 运行

```text
index-probe.exe [--volume C] [--buffer-mb 1]
```

- 默认卷：`C:`
- 默认 DeviceIoControl 输出缓冲：1 MiB；`--buffer-mb N` 可调大
- 结果固定写到本目录 `result.json`（编译期 `CARGO_MANIFEST_DIR`）
- 打开卷失败时仍会写 `result.json`，退出码为 `2`

**权限**：打开 `\\.\C:` 并对其发 USN FSCTL 需要**提升后的管理员令牌**。
请从一个“以管理员身份运行”的终端手动执行；本探针**不会自动提权**，
不会弹 UAC，也不会创建计划任务。

```powershell
# 管理员 PowerShell 中：
& "G:/Coding/tmp/index-probe-target/release/index-probe.exe" --volume C
```

## 本次实测（2026-11-18，当前会话）

当前会话是 `Administrator` 账户但**未提升**（`IsAdmin=False`，`net session` 失败）。

- `CreateFileW`: **FAILED**
  - Win32 = `5` (`ERROR_ACCESS_DENIED`)
  - HRESULT = `0x80070005`
  - 消息：`拒绝访问。`
- 未尝试提权（`elevation_attempted: false`）。
- 因此 `FSCTL_QUERY_USN_JOURNAL` / `FSCTL_ENUM_USN_DATA` /
  `FSCTL_READ_USN_JOURNAL` 本次**未执行**，`mft_enum.entries = 0`、
  `entries_per_second = 0`；这不是性能结果，是权限被拒。
- 解析器单元测试：**5 passed / 0 failed**（合成 V2 记录、UTF-16 中文名、
  8 字节对齐、截断记录、非法 FileNameOffset、JSON 转义含非 BMP 代理对）。
  `result.json` 已用 PowerShell `ConvertFrom-Json` 实际解析通过；所有非 ASCII
  字符以 `\uXXXX` 转义，文件本身是纯 ASCII，避免 Windows 工具把无 BOM UTF-8 解错。
- 探针进程内存：working set ≈ 9.0 MB，peak ≈ 9.0 MB。
- 磁盘占用：crate 源码 ≈ 39 KB；独立 release target ≈ 149.6 MB（`G:/Coding/tmp`）。
  规划中的 C 盘写入 = 0。

`result.json` 就是这次运行的原始结果，保留了真实错误码。

## Win32 87 修复（2026-11-19，FSCTL_READ_USN_JOURNAL）

提权实测（证据备份在 `result-elevated-2026-11-19.json`）：MFT 枚举成功
（2,155,738 条 / 5.584s），但 `FSCTL_READ_USN_JOURNAL` 返回 Win32 87。

**已逐条排除**（证据：windows 0.62.2 crate 源码 + MSDN 文档 + 同一句柄上
QUERY/ENUM 成功）：V0 结构体布局（`#[repr(C)]`，40 字节，字段序正确）、
V0/V1 混用（cbSize=40 与 V0 匹配）、FSCTL 码（0x900BB 正确）、in/out 缓冲
方向、ReasonMask（0xFFFFFFFF 即 MSDN 官方示例值）、共享模式（含
FILE_SHARE_WRITE）、8 字节对齐（121289553176 % 8 == 0）。

**根因**：唯一非规范参数是伪造的 `StartUsn = NextUsn − 1MiB`。
(a) 它不是文档认可的锚点（0 / FirstUsn / 上次读返回的 NextUsn 记录边界）；
(b) 它会过期：该卷 journal 已满（span 245.6MB > MaximumSize 233.8MB，正在
滚动修剪），READ 在 QUERY 之后 5.6s 才执行，起点只落后尾部 1MiB——期间
FirstUsn 一旦越过起点，请求的 USN 已被删除。0.6ms 立即失败 + 0x80070057
符合参数校验拒绝。两种机制（非记录边界被拒 / wrap 竞态）指向同一处代码；
文档称 wrap 应返回 1181 而实测 87，精确触发机制待提权复跑甄别。

**修复**（`src/main.rs`）：
1. READ 前**重新 QUERY** journal，消除 5.6s 过期窗口。
2. 起点改用规范锚点 `FirstUsn`，随后**跟随返回的 NextUsn 游标**直到追平
   尾部（`caught_up`）或 512 轮上限；不再算术伪造 USN。
3. 失败时按 `v0@first_usn → v0@0 → v1@first_usn(Min=2,Max=2)` 阶梯重试
   （仅 87/1181/1179 触发重试），`result.json` 记录每次尝试的错误与读取
   时刻的 journal 快照（`journal_id_used`/`first_usn_at_read`/`next_usn_at_read`），
   下次提权运行即可定位具体拒绝机制。
4. 参数构造抽成纯函数（`select_start_usn`/`build_read_v0`/`build_read_v1`/
   `advance_cursor`），新增 7 个单测：结构体 size_of/字段偏移断言、FSCTL 码
   CTL_CODE 断言、V0 字节像与 MSDN 示例一致、V1 前缀兼容、锚点回归
   （用真实失败数据复现旧公式的 wrap 失效）、游标前进/停止逻辑。
   `cargo test`：**12 passed / 0 failed**。

**状态**：修复已编译 + 单测通过；当前会话未提权（Win32 5），
**提权实测待执行**。`result.json` 现为本次非提权冒烟结果（open.error.win32=5，
如实记录）；提权证据见 `result-elevated-2026-11-19.json`。

## 结论

1. **MFT/USN 路线的第一道门槛是权限，不是吞吐。** 未提升的普通用户进程
   （Winova shell / 启动器按常规就在这个完整性级别）无法打开卷句柄，
   实测 `ERROR_ACCESS_DENIED (5)`。想在 shell 进程内直接建索引是不可行的。
2. 若继续这条路线，需要一个**一次安装、常驻的提升级助手**（Windows 服务或
   等价的高权限 helper）持有卷句柄、做全量 MFT 枚举与 USN 增量 tail，
   再通过命名管道/ALPC 把结果交给非提升的 UI。Everything 也是这个形态。
   代价是安装期管理员授权 + 一个永久的高权限攻击面，需要单独安全评审。
3. 替代方案（不提升）：目录遍历 + `ReadDirectoryChangesW`。无管理员门槛，
   但首次扫描慢、句柄多、变更覆盖不如 USN。
4. **tantivy 暂时不该上。** 当前数据不足以判断 MFT 吞吐；正确顺序是先在有
   管理员权限的终端跑一次本探针，拿到 C: 的 entries 与 entries/s，再决定
   全量索引的启动预算。文件名索引本身不依赖 tantivy；tantivy 只服务后续的
   内容全文搜索，属于第二阶段。
5. 代码与解析逻辑已就绪：提升终端里跑上面的命令即可得到真实数字，无需改代码。

## result.json 字段

- `open`: 卷句柄结果；失败时 `error.win32` / `error.hresult` / `error.message`
- `journal`: JournalID、FirstUsn、NextUsn、LowestValidUsn、MaxUsn、大小参数
- `mft_enum`: `entries`、`files`、`directories`、`rounds`、`elapsed_ms`、
  `entries_per_second`、`reached_eof`、`first_records[]`。
  `entries` 是 FSCTL 返回的 MFT 记录数（在用记录，含 `$MFT` 等 NTFS 元数据；
  不是“用户文件数”的唯一口径），`files`/`directories` 按 FileAttributes 拆分。
- `usn_read`: 起始/结束 USN、读取字节数、记录数、`first_records[]`；
  修复后新增 `caught_up`、`start_usn_source`、`journal_requeried`、
  `journal_id_used`、`first_usn_at_read`、`next_usn_at_read`、`attempts[]`
  （每次参数尝试的 label/start_usn/input_size/error，用于甄别 87 的触发机制）
- `memory`: `working_set_bytes`、`peak_working_set_bytes`
- `read_only: true`、`elevation_attempted: false`：安全边界自证
