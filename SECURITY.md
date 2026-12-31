# 安全策略（Security Policy）

## 信任模型与边界说明

Winova 是一个 Windows 桌面外壳替代程序，安装与部分核心功能（NTFS MFT 索引计划任务、Explorer IFEO 重定向）需要管理员权限。

- **主进程隔离**：第三方扩展始终运行在独立子进程（Win32 Job Object 限制内存与子进程数），主进程不 `LoadLibrary` 任何扩展 DLL。
- **默认限制模式（Restricted Mode）**：扩展系统出厂默认关闭，用户需主动启用；但请注意，Windows 上原生进程并无完美零成本沙箱，安装来源不明的本地扩展存在风险（详见 [docs/extensions.md](docs/extensions.md) §2 与 §4）。
- **零遥测**：Winova 不收集用户数据，不内置第三方统计 SDK。天气小组件仅在启用时请求 Open-Meteo（或用户自配的和风天气接口）获取当前位置天气。

## 报告安全漏洞

如发现可能影响用户系统安全或权限逃逸的漏洞（例如路径穿越、命令注入、提权缺陷），请勿直接在公开 Issue 中披露利用细节；请通过 GitHub Security Advisories（Private Vulnerability Reporting）联系维护者。
