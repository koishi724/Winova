# Measures the two numbers the project is judged by: memory held by the
# Explorer side versus Winova, and idle CPU over a real interval.
#
# Read-only: it samples processes, starts nothing and kills nothing. Run it
# twice — once with Explorer running, once in shadow mode — and paste both
# tables into `docs/roadmap-solo-shell.md`.
#
#   pwsh -File scripts/perf-probe.ps1            # 60 s window, markdown table
#   pwsh -File scripts/perf-probe.ps1 -Seconds 120
#   pwsh -File scripts/perf-probe.ps1 -Csv out.csv
[CmdletBinding()]
param(
    [int]$Seconds = 60,
    [string]$Csv
)

$ErrorActionPreference = 'Stop'

# The Explorer column is the shell plus the three packaged helpers Windows
# starts with it; the Winova column is the shell plus its file manager and
# watchdog. Names are what `Get-Process` calls them.
$explorerSide = @('explorer', 'SearchHost', 'StartMenuExperienceHost', 'ShellExperienceHost')
$winovaSide = @('winova', 'winova-fileman', 'winova-guard')
$all = $explorerSide + $winovaSide
$cores = [Environment]::ProcessorCount

function Get-Rows {
    $rows = @()
    foreach ($name in $all) {
        $procs = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
        if ($procs.Count -eq 0) { continue }
        $rows += [pscustomobject]@{
            Name    = $name
            Count   = $procs.Count
            Ws      = ($procs | Measure-Object -Property WorkingSet64 -Sum).Sum
            Private = ($procs | Measure-Object -Property PrivateMemorySize64 -Sum).Sum
            # `CPU` is total processor seconds, so a delta over time is load.
            Cpu     = ($procs | Measure-Object -Property CPU -Sum).Sum
        }
    }
    return $rows
}

function Format-Mb([double]$bytes) {
    '{0:N1}' -f ($bytes / 1MB)
}

Write-Host "sampling $Seconds s over $cores logical cores; do not touch the machine" -ForegroundColor DarkGray
$before = Get-Rows
Start-Sleep -Seconds $Seconds
$after = Get-Rows

$rows = foreach ($now in $after) {
    $was = $before | Where-Object Name -eq $now.Name
    $cpuBefore = if ($was) { $was.Cpu } else { $now.Cpu }
    $delta = [Math]::Max(0, $now.Cpu - $cpuBefore)
    [pscustomobject]@{
        Process  = $now.Name
        Instances = $now.Count
        'WS MB'  = Format-Mb $now.Ws
        'Private MB' = Format-Mb $now.Private
        # Idle shells spend well under a second of CPU per minute, which
        # rounds to 0.00 %: milliseconds per minute keeps the number readable.
        'CPU ms/min' = '{0:N0}' -f ($delta / $Seconds * 60000)
        'CPU of one core %' = '{0:N2}' -f ($delta / $Seconds * 100)
    }
}

$rows | Format-Table -AutoSize | Out-String -Width 200 | Write-Host

function Sum-Side($names) {
    $picked = $after | Where-Object { $names -contains $_.Name }
    [pscustomobject]@{
        Processes = ($picked | Measure-Object).Count
        WS = ($picked | Measure-Object -Property Ws -Sum).Sum
        Private = ($picked | Measure-Object -Property Private -Sum).Sum
    }
}

$explorerTotal = Sum-Side $explorerSide
$winovaTotal = Sum-Side $winovaSide

Write-Host 'markdown' -ForegroundColor DarkGray
@"
| side | processes | working set | private |
|---|---|---|---|
| Explorer side | $($explorerTotal.Processes) | $(Format-Mb $explorerTotal.WS) MB | $(Format-Mb $explorerTotal.Private) MB |
| Winova | $($winovaTotal.Processes) | $(Format-Mb $winovaTotal.WS) MB | $(Format-Mb $winovaTotal.Private) MB |
"@ | Write-Host

if ($Csv) {
    $rows | Export-Csv -Path $Csv -NoTypeInformation -Encoding utf8
    Write-Host "csv: $Csv" -ForegroundColor DarkGray
}

if ($explorerTotal.Processes -eq 0) {
    Write-Host 'note: Explorer is not running — this is the shadow-mode picture.' -ForegroundColor Yellow
}
if ($winovaTotal.Processes -eq 0) {
    Write-Host 'note: Winova is not running — this is the plain-Explorer baseline.' -ForegroundColor Yellow
}
