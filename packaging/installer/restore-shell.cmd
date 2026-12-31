@echo off
setlocal
title Restore Windows Shell - Winova Recovery
net session >nul 2>&1
if %errorlevel% neq 0 goto elevate
goto main

:elevate
echo Requesting administrator privileges...
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
exit /b

:main
echo [1/6] Stopping Winova processes...
taskkill /F /IM winova.exe >nul 2>&1
taskkill /F /IM winova-fileman.exe >nul 2>&1
taskkill /F /IM winova-settings.exe >nul 2>&1
taskkill /F /IM winova-drop.exe >nul 2>&1
taskkill /F /IM winova-bt.exe >nul 2>&1
taskkill /F /IM winova-ai.exe >nul 2>&1

echo [2/6] Restoring shell registry settings...
if exist "%~dp0winova.exe" "%~dp0winova.exe" --restore-shell

reg query "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell 2>nul | findstr /I "winova.exe" >nul
if not errorlevel 1 reg add "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /t REG_SZ /d "explorer.exe" /f >nul
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v Winova /f >nul 2>&1
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v WinovaGuard /f >nul 2>&1

reg query "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe" /v Debugger 2>nul | findstr /I "winova-fileman.exe" >nul
if not errorlevel 1 reg delete "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe" /v Debugger /f >nul 2>&1

reg query "HKCU\Software\Classes\Folder\shell\open\command" 2>nul | findstr /I "winova-fileman.exe" >nul
if not errorlevel 1 reg delete "HKCU\Software\Classes\Folder\shell\open\command" /f >nul 2>&1

reg query "HKCU\Software\Classes\Directory\shell\open\command" 2>nul | findstr /I "winova-fileman.exe" >nul
if not errorlevel 1 reg delete "HKCU\Software\Classes\Directory\shell\open\command" /f >nul 2>&1

reg query "HKCU\Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}\InProcServer32" 2>nul | findstr /I "winova_shellhost.dll" >nul
if not errorlevel 1 reg delete "HKCU\Software\Classes\CLSID\{9BA05972-F6A8-11CF-A442-00A0C90A8F39}" /f >nul 2>&1

echo [3/6] Removing file index scheduled task...
if exist "%~dp0winova-index.exe" "%~dp0winova-index.exe" --uninstall >nul 2>&1
taskkill /F /IM winova-index.exe >nul 2>&1

echo [4/6] Restoring Windows Search service (if changed by Winova)...
set "WS_FILE="
if exist "%LOCALAPPDATA%\Winova\wsearch-original.txt" set "WS_FILE=%LOCALAPPDATA%\Winova\wsearch-original.txt"
if not defined WS_FILE if exist "%~dp0wsearch-original.txt" set "WS_FILE=%~dp0wsearch-original.txt"
if defined WS_FILE (
  set /p WS_ORIG=<"%WS_FILE%"
  if not defined WS_ORIG set "WS_ORIG=delayed-auto"
  echo   Restoring WSearch start type to %WS_ORIG%...
  sc config WSearch start= %WS_ORIG% >nul 2>&1
  if /I not "%WS_ORIG%"=="disabled" if /I not "%WS_ORIG%"=="demand" sc start WSearch >nul 2>&1
  del /f /q "%LOCALAPPDATA%\Winova\wsearch-original.txt" >nul 2>&1
  del /f /q "%~dp0wsearch-original.txt" >nul 2>&1
)

echo [5/6] Starting Windows Explorer...
start "" "%WINDIR%\explorer.exe"

echo [6/6] Done.
echo.
echo Windows Explorer has been restored for this session and next logon.
echo If you want to remove Winova completely, open Settings - Apps - Winova - Uninstall.
echo You can also restart your PC now to verify a clean Windows login.
pause
