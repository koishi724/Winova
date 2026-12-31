Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "StrFunc.nsh"
${Using:StrFunc} UnStrStr

!ifndef VERSION
  !define VERSION "0.1.9"
!endif
!ifndef STAGE
  !define STAGE "stage"
!endif
!ifndef OUTFILE
  !define OUTFILE "Winova-setup.exe"
!endif

Name "Winova"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\Winova"
InstallDirRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "InstallLocation"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
BrandingText "Winova ${VERSION} - Windows Shell"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Winova"
VIAddVersionKey "FileDescription" "Winova Shell Installer"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "LegalCopyright" "AGPL-3.0-or-later"

!define MUI_ICON "${NSISDIR}\Contrib\Graphics\Icons\modern-install.ico"
!define MUI_UNICON "${NSISDIR}\Contrib\Graphics\Icons\modern-uninstall.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "欢迎使用 Winova 测试版"
!define MUI_WELCOMEPAGE_TEXT "Winova 是替代 Windows 资源管理器外壳的桌面环境（Dock、菜单栏、启动台、寻访、智能搜索）。$\r$\n$\r$\n本次安装会自动接管登录外壳：重启后由 Winova 替代 explorer.exe 桌面。$\r$\n$\r$\n如遇任何问题，桌面上的「恢复 Windows 外壳」或控制面板的「卸载」都会一键还原系统。$\r$\n$\r$\n注意：本测试包未做代码签名，SmartScreen 蓝色提示请选择「仍要运行」。"
!define MUI_FINISHPAGE_TITLE "Winova 已安装并配置为登录外壳"
!define MUI_FINISHPAGE_TEXT "已写入登录 Shell、自启动与索引服务。$\r$\n$\r$\n重启电脑后将直接进入 Winova 桌面（不再启动系统 explorer.exe）。$\r$\n如需回到 Windows 原生桌面：双击桌面「恢复 Windows 外壳」，或在「卸载程序」中卸载 Winova（卸载会自动恢复系统）。"
!define MUI_FINISHPAGE_REBOOT "立即重启电脑以进入 Winova（推荐）"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "SimpChinese"

Section "Install" SEC01
  SetRegView 64
  SetOutPath "$INSTDIR"

  ; 若是在 Winova 桌面下重复安装：先退出旧外壳、恢复资源管理器，避免文件锁与黑屏
  IfFileExists "$INSTDIR\winova.exe" 0 no_old_shell
    nsExec::ExecToStack '"$INSTDIR\winova.exe" --restore-shell'
    Pop $0
    Pop $1
  no_old_shell:
  nsExec::ExecToStack 'taskkill /F /IM winova.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-fileman.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-settings.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-index.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-drop.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-bt.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-ai.exe'
  Pop $0
  ; 确保当前桌面有资源管理器可用（若原来在 Winova 会话内升级）
  Exec '"$WINDIR\explorer.exe"'

  File "${STAGE}\winova.exe"
  File "${STAGE}\winova-fileman.exe"
  File "${STAGE}\winova-settings.exe"
  File "${STAGE}\winova-index.exe"
  File "${STAGE}\winova_shellhost.dll"
  File "${STAGE}\VCRUNTIME140.dll"
  File "${STAGE}\winova-ai.exe"
  File "${STAGE}\winova-drop.exe"
  File "${STAGE}\winova-bt.exe"
  File "${STAGE}\LICENSE"
  File "${STAGE}\restore-shell.cmd"
  File "${STAGE}\使用说明.txt"

  ; 1) 索引计划任务（SYSTEM 权限读 NTFS MFT）
  nsExec::ExecToStack '"$INSTDIR\winova-index.exe" --install'
  Pop $0
  Pop $1
  ${If} $0 != 0
    MessageBox MB_OK|MB_ICONEXCLAMATION "文件索引服务注册未成功（不影响 Dock/寻访使用，全盘文件名搜索会降级）：$\r$\n$1"
  ${EndIf}

  ; 2) 登录外壳接管（Shell + Run + WinovaGuard，自动备份原值到 shell-original.json）
  nsExec::ExecToStack '"$INSTDIR\winova.exe" --install-shell'
  Pop $0
  Pop $1
  ${If} $0 != 0
    MessageBox MB_YESNO|MB_ICONSTOP "登录外壳写入失败：$\r$\n$1$\r$\n$\r$\n是否立即回滚并退出安装？" IDYES do_rollback IDNO skip_rollback
    do_rollback:
      Exec '"$INSTDIR\restore-shell.cmd"'
      Abort "已回滚外壳设置"
    skip_rollback:
  ${EndIf}

  ; 3) IFEO 拦截 explorer 重定向到寻访 + 文件夹关联 + ShellHost COM 宿主
  nsExec::ExecToStack '"$INSTDIR\winova.exe" --install-ifeo'
  Pop $0
  Pop $1
  ${If} $0 != 0
    DetailPrint "IFEO 未完全写入"
  ${EndIf}
  nsExec::ExecToStack '"$INSTDIR\winova.exe" --install-assoc'
  Pop $0
  WriteRegStr HKCU "Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32" "" "$INSTDIR\winova_shellhost.dll"
  WriteRegStr HKCU "Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32" "ThreadingModel" "Both"

  ; 注册卸载项
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "DisplayName" "Winova"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "Publisher" "Winova"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "DisplayIcon" "$INSTDIR\winova.exe,0"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "NoRepair" 1

  ; 开始菜单与桌面急救入口
  CreateDirectory "$SMPROGRAMS\Winova"
  CreateShortcut "$SMPROGRAMS\Winova\Winova 设置.lnk" "$INSTDIR\winova-settings.exe"
  CreateShortcut "$SMPROGRAMS\Winova\恢复 Windows 外壳（急救）.lnk" "$INSTDIR\restore-shell.cmd" "" "$WINDIR\System32\shell32.dll" 38
  CreateShortcut "$SMPROGRAMS\Winova\卸载 Winova（自动还原系统）.lnk" "$INSTDIR\uninstall.exe"
  CreateShortcut "$DESKTOP\恢复 Windows 外壳.lnk" "$INSTDIR\restore-shell.cmd" "" "$WINDIR\System32\shell32.dll" 38

  WriteUninstaller "$INSTDIR\uninstall.exe"
SectionEnd

Function un.onInit
  SetRegView 64
  ReadRegStr $INSTDIR HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova" "InstallLocation"
  ${If} $INSTDIR == ""
    StrCpy $INSTDIR "$EXEDIR"
  ${EndIf}
FunctionEnd

Section "Uninstall"
  SetRegView 64

  ; 1) 先精确恢复 Winlogon / Run / 关联 / IFEO
  IfFileExists "$INSTDIR\winova.exe" 0 after_bin_restore
    nsExec::ExecToStack '"$INSTDIR\winova.exe" --restore-shell'
    Pop $0
    Pop $1
  after_bin_restore:

  ; 2) 不依赖 Winova 二进制的注册表兜底恢复（仅当值仍指向 Winova 时）
  ReadRegStr $R1 HKCU "Software\Microsoft\Windows NT\CurrentVersion\Winlogon" "Shell"
  ${UnStrStr} $R3 $R1 "winova.exe"
  ${If} $R3 != ""
    WriteRegStr HKCU "Software\Microsoft\Windows NT\CurrentVersion\Winlogon" "Shell" "explorer.exe"
  ${EndIf}
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Winova"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "WinovaGuard"

  ReadRegStr $R1 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe" "Debugger"
  ${UnStrStr} $R3 $R1 "winova-fileman.exe"
  ${If} $R3 != ""
    DeleteRegValue HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe" "Debugger"
  ${EndIf}

  ReadRegStr $R1 HKCU "Software\Classes\Folder\shell\open\command" ""
  ${UnStrStr} $R3 $R1 "winova-fileman.exe"
  ${If} $R3 != ""
    DeleteRegKey HKCU "Software\Classes\Folder\shell\open\command"
  ${EndIf}
  ReadRegStr $R1 HKCU "Software\Classes\Directory\shell\open\command" ""
  ${UnStrStr} $R3 $R1 "winova-fileman.exe"
  ${If} $R3 != ""
    DeleteRegKey HKCU "Software\Classes\Directory\shell\open\command"
  ${EndIf}

  ReadRegStr $R1 HKCU "Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32" ""
  ${UnStrStr} $R3 $R1 "winova_shellhost.dll"
  ${If} $R3 != ""
    DeleteRegKey HKCU "Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}"
  ${EndIf}

  ; 3) 移除索引计划任务并停止所有 Winova 进程
  IfFileExists "$INSTDIR\winova-index.exe" 0 after_idx_uninst
    nsExec::ExecToStack '"$INSTDIR\winova-index.exe" --uninstall'
    Pop $0
  after_idx_uninst:
  nsExec::ExecToStack 'taskkill /F /IM winova.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-fileman.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-settings.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-index.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-drop.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-bt.exe'
  Pop $0
  nsExec::ExecToStack 'taskkill /F /IM winova-ai.exe'
  Pop $0

  ; 4) 立即把 Windows 资源管理器拉回来（不等退出）
  Exec '"$WINDIR\explorer.exe"'

  ; 5) 清理文件、快捷方式与注册表项
  Delete "$DESKTOP\恢复 Windows 外壳.lnk"
  RMDir /r "$SMPROGRAMS\Winova"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Winova"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR"
SectionEnd
