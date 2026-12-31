Winova 测试版（内部小范围测试包）
====================================================

一、安装与进入方式
1. 双击 Winova-0.1.9-x64-setup.exe。
2. 如果弹出 Windows SmartScreen 蓝色窗口（“Windows 已保护你的电脑”），
   点击「更多信息」→「仍要运行」。这是测试包未购买商业代码签名证书导致的，属正常现象。
3. 安装向导可自由选择安装选项：
   - 接管登录外壳（重启后直接进入 Winova，替代 explorer.exe 桌面）
   - 接管文件夹与「在文件夹中显示」（由寻访替代系统资源管理器）
   - 注册 Winova 极速文件索引（读取 NTFS MFT，默认开启）
   - 停用 Windows 原生索引服务 WSearch（可选开关，默认开启，避免双份索引重复占用内存与磁盘；
     安装程序会备份原始启动类型，卸载或恢复外壳时自动还原）
4. 安装完成后【建议重启电脑】以体验完整接管效果。

二、常用入口与功能亮点
- Win 键：启动台（Launchpad）
- Win + S：智能搜索（应用、全盘文件、计算、剪贴板历史）
- Win + E / 打开文件夹：寻访（替代资源管理器文件窗口，支持连体标签、命令输入、完整撤销）
- 顶部灵动岛：音乐控制、AI 编码工具任务状态、来电与短信验证码提醒
- 手机轻互通：在「Winova 设置 → 智能」中可开启原生蓝牙互通（免手机 App 来电/短信）或局域网二维码闪传
- 桌面 / Dock 右键：个性化菜单与主动退出（主动退出不会自动重启；仅异常崩溃时由守护拉回）
- 「Winova 设置」（开始菜单 Winova 文件夹内或 Dock 右键）：外观、Dock、菜单栏、灵动岛、声音、系统配置

三、不想用了 / 出问题怎么回滚（重要）
方式 A：桌面上的【恢复 Windows 外壳】快捷方式
  - 双击后会请求管理员权限，随后自动关闭 Winova、还原注册表登录 Shell、
    移除 IFEO 拦截与 COM 宿主、清理索引任务、还原 Windows Search 服务，并立即拉回 Windows 原生桌面。
方式 B：直接卸载 Winova
  - 在「开始菜单 → Winova → 卸载 Winova」或 Windows「设置 → 应用 → 安装的应用」中卸载。
  - 卸载向导会自动执行完整回滚并立即启动 explorer.exe。
方式 C：极端情况连桌面都进不去（极低概率，已有多重防护）
  - 按 Ctrl+Shift+Esc 打开任务管理器 →「文件」→「运行新任务」→ 输入 cmd 回车，执行：
      reg delete "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /f
      reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v Winova /f
      reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v WinovaGuard /f
      start explorer.exe

四、已知边界（测试前请有心理预期）
- 这是「替代外壳」而不是美化插件：装好后不与系统任务栏并存显示。
- 第三方软件若依赖任务栏 API（如下载进度条显示在任务栏图标上、任务栏缩略图按钮）不会显示在 Dock 上。
- 系统原生开始菜单、Win+Tab 多桌面、Win+Z 分屏布局已被有意移除，分别用启动台、智能搜索和窗口拖拽替代。
- 若发现 bug，请提供：
  1) %LOCALAPPDATA%\Winova\trace.log 与 crash.log（如果存在）
  2) 复现步骤与截图

五、开源许可与源码
- Winova 采用 AGPL-3.0-or-later 许可证（完整条款见安装目录 LICENSE）。
- 完整源码托管于 GitHub 开源仓库，欢迎提交 Issue 与社区扩展。
