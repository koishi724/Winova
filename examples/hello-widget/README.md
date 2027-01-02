# Hello Winova 示例小组件扩展

这是一个零第三方依赖的最小可运行扩展：只需要本机装有 Python 3.8+，入口为 `main.py`（协议细节见 `crates/winova-ext/src/protocol.rs`）。

## 它演示了什么

- 桌面小组件（`widget` 表面，158×158）：把预乘 `BGRA8` 像素写入命名共享内存 `shm_name` 前 16 字节头 `WEXT + version + w + h`，随后发送 `frame` 消息通知主进程合成。
- 灵动岛推送（`island` 表面）：通过 `request` 调用 `island.push` 弹出自定义提示。
- 全局命令（`command` 表面）：在 `Win+S` 智能搜索里搜 `hello` 即可触发。
- KV 持久化：通过 `storage.kv` 读写点击计数，扩展目录由系统隔离管理。

## 导入运行（方式一：直接复制本目录）

1. 把整个 `examples/hello-widget` 文件夹复制到 `%LOCALAPPDATA%\Winova\extensions\winova.example.hello\`（保证 `manifest.json` 直接位于该目录下），或在设置页使用“从本地安装扩展”（也可先打成 `.zip` 导入，安装器支持顶层或单层子目录的 `manifest.json`）。
2. 在 Winova 设置中开启「扩展系统」（对应 `extensions_enabled`），桌面即会出现「Hello Winova」卡片。

## 开发模式热重载（修改代码 1 秒内自动生效）

1. 用命令行或设置页开启该扩展的目录监听（持久化在 `%LOCALAPPDATA%\Winova\extensions-state.json` 的 `dev_watch`）：
   - API：`winova_ext::registry::set_dev_watch("winova.example.hello", true)`
   - 或直接在该 JSON 中写入 `"dev_watch": ["winova.example.hello"]`。
2. 确保该扩展由开发目录加载（`--ext-dev` 或直接编辑已安装目录 `%LOCALAPPDATA%\Winova\extensions\winova.example.hello\main.py`）。
3. 每次保存 `main.py` 或资源文件后，后台 `ReadDirectoryChangesW` 监听器会做 800ms 合并去抖，随后只热重启这一个扩展进程并刷新桌面小组件画布，其他扩展不受影响。

## 卸载 / 关闭

- 临时停用：`winova_ext::registry::set_enabled("winova.example.hello", false)`（状态持久化，重启后仍保持停用）。
- 彻底移除：删除上述安装目录（或调用 `registry::remove`），删除后其启停/热重载状态记录也会一并清理。
