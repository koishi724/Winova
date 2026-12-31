<#
.SYNOPSIS
    Fake per-app audio sessions for exercising Winova's HUD mixer.

.DESCRIPTION
    Windows PowerShell keeps its file description when the executable is copied,
    so fakeA.exe..fakeF.exe all show up in the mixer as separate apps (the mixer
    merges by executable path). Each copy loops a silent WAV through
    System.Media.SoundPlayer, which creates a real render session.

    Actions:
      setup    create the temp dir, silence.wav and fakeA.exe..fakeF.exe
      start    launch the requested number of fake sessions (default 6)
      status   list running fake processes
      stop     stop every fake[A-F].exe process (never powershell.exe)
      cleanup  stop, then remove the temp directory

    Only processes whose name matches ^fake[A-F]$ are ever stopped. The user's
    own powershell.exe is never touched.

.PARAMETER Action
    setup | start | status | stop | cleanup

.PARAMETER Count
    How many fake apps to prepare/start (1..6, default 6).

.PARAMETER Seconds
    Lifetime of each fake process in seconds (default 180).

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fake-audio.ps1 setup
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fake-audio.ps1 start
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fake-audio.ps1 status
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fake-audio.ps1 cleanup
#>
[CmdletBinding()]
param(
    [ValidateSet('setup', 'start', 'status', 'stop', 'cleanup')]
    [string]$Action = 'start',

    [ValidateRange(1, 6)]
    [int]$Count = 6,

    [ValidateRange(10, 3600)]
    [int]$Seconds = 180
)

$ErrorActionPreference = 'Stop'

$TmpDir = 'G:/Coding/tmp/winova-fake-audio'
$WavPath = Join-Path $TmpDir 'silence.wav'
$LoopScript = Join-Path $TmpDir 'loop.ps1'
$SourceExe = 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe'
$Ffmpeg = 'G:/Coding/ffmpeg/bin/ffmpeg.exe'
$Names = @('fakeA', 'fakeB', 'fakeC', 'fakeD', 'fakeE', 'fakeF')

function Get-FakeProcesses {
    # Deliberately name-based: only the six fake executables.
    Get-Process -ErrorAction SilentlyContinue |
        Where-Object { $_.ProcessName -match '^fake[A-F]$' }
}

function New-SilenceWav {
    # Prefer ffmpeg, but the copy at $Ffmpeg has been observed to be a renamed
    # powershell.exe; fall back to Python's wave module in that case.
    $ffmpegWorks = $false
    if (Test-Path -LiteralPath $Ffmpeg) {
        try {
            $probe = (& $Ffmpeg -version 2>&1 | Out-String)
            $ffmpegWorks = $probe -match 'ffmpeg version'
        } catch {
            $ffmpegWorks = $false
        }
    }
    if ($ffmpegWorks) {
        & $Ffmpeg -hide_banner -loglevel error -f lavfi -i anullsrc=r=44100:cl=stereo -t 120 -c:a pcm_s16le -y $WavPath
        return
    }

    Write-Warning "ffmpeg unavailable or not a real ffmpeg; writing silence.wav with Python"
    $script = @"
import wave
w = wave.open(r'$WavPath', 'wb')
w.setnchannels(2)
w.setsampwidth(2)
w.setframerate(44100)
chunk = b'\x00' * (44100 * 4)
for _ in range(120):
    w.writeframes(chunk)
w.close()
"@
    & python -c $script
}

function Invoke-Setup {
    New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

    if (-not (Test-Path -LiteralPath $WavPath)) {
        New-SilenceWav
        if (-not (Test-Path -LiteralPath $WavPath)) {
            throw "could not produce $WavPath"
        }
    }

    if (-not (Test-Path -LiteralPath $SourceExe)) {
        throw "PowerShell source not found at $SourceExe"
    }

    for ($i = 0; $i -lt $Count; $i++) {
        $target = Join-Path $TmpDir ($Names[$i] + '.exe')
        if (-not (Test-Path -LiteralPath $target)) {
            Copy-Item -LiteralPath $SourceExe -Destination $target
        }
    }

    # A script file is more reliable than -EncodedCommand through
    # Start-Process: the encoded variant was observed to launch a process that
    # never ran the command.
    $loop = @'
param(
    [string]$WavPath = 'G:\Coding\tmp\winova-fake-audio\silence.wav',
    [int]$Seconds = 180
)
$p = New-Object System.Media.SoundPlayer $WavPath
$p.Load()
$p.PlayLooping()
Start-Sleep $Seconds
'@
    Set-Content -LiteralPath $LoopScript -Value $loop -Encoding UTF8

    Write-Output "setup: $TmpDir ready (wav=$WavPath, exes=$Count)"
}

function Invoke-Start {
    Invoke-Setup | Out-Null

    for ($i = 0; $i -lt $Count; $i++) {
        $name = $Names[$i]
        $exe = Join-Path $TmpDir ($name + '.exe')
        if (-not (Test-Path -LiteralPath $exe)) {
            throw "missing $exe (run: $($MyInvocation.MyCommand.Name) setup)"
        }
        if (Get-Process -Name $name -ErrorAction SilentlyContinue) {
            Write-Output "start: $name already running, skipped"
            continue
        }
        Start-Process -FilePath $exe `
            -ArgumentList @(
                '-NoProfile', '-WindowStyle', 'Hidden', '-ExecutionPolicy', 'Bypass',
                '-File', $LoopScript, '-WavPath', $WavPath, '-Seconds', $Seconds
            ) `
            -WindowStyle Hidden | Out-Null
        Write-Output "start: $name launched"
    }

    Start-Sleep -Seconds 2
    Invoke-Status
}

function Invoke-Status {
    $procs = Get-FakeProcesses
    if (-not $procs) {
        Write-Output 'status: no fake sessions running'
        return
    }
    foreach ($proc in $procs) {
        $path = try { $proc.Path } catch { '<path unavailable>' }
        Write-Output ("{0,-8} pid={1,-6} start={2:HH:mm:ss} path={3}" -f
            $proc.ProcessName, $proc.Id, $proc.StartTime, $path)
    }
}

function Invoke-Stop {
    $procs = Get-FakeProcesses
    if (-not $procs) {
        Write-Output 'stop: no fake sessions running'
        return
    }
    foreach ($proc in $procs) {
        $label = "{0} pid={1}" -f $proc.ProcessName, $proc.Id
        Stop-Process -Id $proc.Id -Force
        Write-Output "stop: $label"
    }
}

switch ($Action) {
    'setup'   { Invoke-Setup }
    'start'   { Invoke-Start }
    'status'  { Invoke-Status }
    'stop'    { Invoke-Stop }
    'cleanup' {
        Invoke-Stop
        if (Test-Path -LiteralPath $TmpDir) {
            Remove-Item -LiteralPath $TmpDir -Recurse -Force
            Write-Output "cleanup: removed $TmpDir"
        }
    }
}
