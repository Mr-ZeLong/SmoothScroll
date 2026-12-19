# SmoothScroll — per-user uninstaller for the native Rust build.
#
# What it does (current user only, no admin required):
#   1. Stops SmoothScroll processes for the installed executable (the tray
#      runtime and its on-demand UI child share the same exe path).
#   2. Removes the HKCU\...\Run\SmoothScroll autostart value.
#   3. Backs up the config directory (settings.json, stats.json, logs/,
#      backups/) to a sibling `uninstall-backup-<timestamp>` directory, then
#      removes the config directory. Use -KeepConfig to skip both.
#   4. Optionally removes the executable (-RemoveBinary).
#
# The script never touches other users, other installations (scratch deploy
# dirs under E:\SmoothScrollTest), or the repository.
#
# Usage:
#   pwsh -NoProfile -File scripts/uninstall.ps1 -WhatIf
#   pwsh -NoProfile -File scripts/uninstall.ps1
#   pwsh -NoProfile -File scripts/uninstall.ps1 -KeepConfig
#   pwsh -NoProfile -File scripts/uninstall.ps1 -RemoveBinary
#   pwsh -NoProfile -File scripts/uninstall.ps1 -ConfigDir 'D:\portable\config' -ExePath 'D:\portable\smoothscroll-native.exe' -RemoveBinary
#
# Parameters:
#   -ConfigDir <path>    Config directory (default: %APPDATA%\SmoothScroll\SmoothScroll\config)
#   -ExePath <path>      Installed exe (default: path parsed from the HKCU Run entry)
#   -BackupRoot <path>   Where to create the uninstall backup (default: sibling of ConfigDir)
#   -KeepConfig          Do not back up or remove the config directory
#   -RemoveBinary        Also delete the installed executable (default: keep)
#   -WhatIf              Preview every action without changing anything
#   -Confirm:$false      Skip the confirmation prompt
#
# Backup example:
#   %APPDATA%\SmoothScroll\SmoothScroll\config      -> removed
#   %APPDATA%\SmoothScroll\SmoothScroll\uninstall-backup-20261219-193000\  -> kept
#
# This script is intentionally not run by the build/deploy scripts.

[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'High')]
param(
    [string]$ConfigDir = (Join-Path $env:APPDATA 'SmoothScroll\SmoothScroll\config'),
    [string]$ExePath = '',
    [string]$BackupRoot = '',
    [switch]$KeepConfig,
    [switch]$RemoveBinary
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$PSStyle.OutputRendering = 'PlainText'

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runValue = 'SmoothScroll'

function Get-RunEntry {
    try {
        return (Get-ItemProperty -Path $runKey -Name $runValue -ErrorAction Stop).$runValue
    } catch {
        return $null
    }
}

function Get-ExeFromRunEntry([string]$entry) {
    if ([string]::IsNullOrWhiteSpace($entry)) { return '' }
    $m = [regex]::Match($entry, '^\s*"([^"]+)"')
    if ($m.Success) { return $m.Groups[1].Value }
    return ($entry.Trim() -split '\s+')[0]
}

function Get-TargetProcesses([string]$exe) {
    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    if ($exe) {
        $name = [System.IO.Path]::GetFileName($exe)
        return @($all | Where-Object { $_.Name -ieq $name -and $_.ExecutablePath -ieq $exe })
    }
    return @($all | Where-Object {
        $_.Name -in @('smoothscroll-native.exe', 'smoothscroll-app.exe') -and
        $_.ExecutablePath -notlike '*\SmoothScrollTest\*'
    })
}

"== SmoothScroll uninstall =="
"config dir : $ConfigDir"

$runEntry = Get-RunEntry
$runExe = Get-ExeFromRunEntry ([string]$runEntry)
"autostart  : $(if ($runEntry) { "[$runEntry]" } else { '(none)' })"
if (-not $ExePath -and $runExe) { $ExePath = $runExe }
if ($ExePath) { "exe        : $ExePath" } else { "exe        : (not determined; pass -ExePath for binary removal)" }

# --- 1. stop the runtime and its UI child ---------------------------------------------
$targets = @(Get-TargetProcesses $ExePath)
if ($targets.Count -eq 0) {
    "processes  : none running"
} else {
    $stopped = @()
    foreach ($p in $targets) {
        $label = "process $($p.Name) (PID $($p.ProcessId))"
        if ($PSCmdlet.ShouldProcess($label, 'Stop')) {
            Stop-Process -Id ([int]$p.ProcessId) -Force -ErrorAction SilentlyContinue
            $stopped += [int]$p.ProcessId
        }
    }
    if ($stopped.Count -gt 0) {
        # Let the runtime's parent-PID watchdog close the UI child cleanly.
        for ($i = 0; $i -lt 15; $i++) {
            Start-Sleep -Milliseconds 200
            if (@(Get-TargetProcesses $ExePath).Count -eq 0) { break }
        }
        $left = @(Get-TargetProcesses $ExePath)
        foreach ($p in $left) {
            if ($PSCmdlet.ShouldProcess("process $($p.Name) (PID $($p.ProcessId))", 'Stop (child still running)')) {
                Stop-Process -Id ([int]$p.ProcessId) -Force -ErrorAction SilentlyContinue
                $stopped += [int]$p.ProcessId
            }
        }
        "stopped    : $($stopped -join ',')"
    } else {
        "stopped    : (preview only)"
    }
}

# --- 2. remove the HKCU Run autostart value -------------------------------------------
if ($null -ne $runEntry) {
    if ($PSCmdlet.ShouldProcess("HKCU\Software\Microsoft\Windows\CurrentVersion\Run\$runValue", 'Remove autostart entry')) {
        Remove-ItemProperty -Path $runKey -Name $runValue -ErrorAction Stop
        "autostart  : removed"
    }
} else {
    "autostart  : nothing to remove"
}

# --- 3. backup + remove config dir (settings, stats, logs, backups) -------------------
$resolvedCfg = [System.IO.Path]::GetFullPath($ConfigDir)
$driveRoot = [System.IO.Path]::GetPathRoot($resolvedCfg)
if ([string]::IsNullOrWhiteSpace($resolvedCfg) -or $resolvedCfg.Length -lt 8 -or $resolvedCfg.TrimEnd('\') -ieq $driveRoot.TrimEnd('\')) {
    throw "Refusing to operate on suspicious config directory: '$resolvedCfg'"
}

if ($KeepConfig) {
    "config     : kept (-KeepConfig); no backup, nothing removed"
} elseif (-not (Test-Path -LiteralPath $resolvedCfg)) {
    "config     : not present ($resolvedCfg)"
} else {
    $backupDir = ''
    if ($BackupRoot) {
        $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
        $backupDir = Join-Path ([System.IO.Path]::GetFullPath($BackupRoot)) "uninstall-backup-$stamp"
    } else {
        $parent = Split-Path -Parent $resolvedCfg
        $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
        $backupDir = Join-Path $parent "uninstall-backup-$stamp"
    }
    if ($PSCmdlet.ShouldProcess($resolvedCfg, "Back up to $backupDir and remove")) {
        New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
        Get-ChildItem -LiteralPath $resolvedCfg -Force | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $backupDir -Recurse -Force
        }
        $copied = @(Get-ChildItem -LiteralPath $backupDir -Force)
        "backup     : $backupDir ($($copied.Count) item(s))"
        # Only remove the config dir once the backup exists and is non-empty
        # (an empty config dir is fine to remove without backup content).
        $hadFiles = @(Get-ChildItem -LiteralPath $resolvedCfg -Force).Count -gt 0
        if (-not $hadFiles -or $copied.Count -gt 0) {
            Remove-Item -LiteralPath $resolvedCfg -Recurse -Force
            "config     : removed"
        } else {
            "config     : backup looked empty; left in place for safety"
        }
    } else {
        "config     : would back up to $backupDir and remove (preview only)"
    }
}

# --- 4. optional binary removal --------------------------------------------------------
if ($RemoveBinary) {
    if (-not $ExePath) {
        "binary     : skipped (exe path unknown; pass -ExePath)"
    } elseif (-not (Test-Path -LiteralPath $ExePath)) {
        "binary     : not found ($ExePath)"
    } else {
        $stillRunning = @(Get-TargetProcesses $ExePath)
        if ($stillRunning.Count -gt 0) {
            "binary     : skipped (still running: $($stillRunning.ProcessId -join ','))"
        } elseif ($PSCmdlet.ShouldProcess($ExePath, 'Remove executable')) {
            Remove-Item -LiteralPath $ExePath -Force
            "binary     : removed $ExePath"
        }
    }
} else {
    "binary     : kept (pass -RemoveBinary to delete the exe)"
}

"== done =="
