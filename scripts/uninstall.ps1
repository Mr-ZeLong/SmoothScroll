# SmoothScroll — per-user uninstaller for the native Rust build.
#
# What it does (current user only, no admin required):
#   1. Stops SmoothScroll processes for the installed executable (the tray
#      runtime and its on-demand UI child share the same exe path). Processes
#      are matched ONLY by exact executable path (-ExePath or the path in the
#      Run entry); the script never stops processes by name.
#   2. Backs up the config directory (settings.json, logs/, backups/) to a
#      sibling `uninstall-backup-<timestamp>` directory, then
#      removes the config directory. Use -KeepConfig to skip both.
#   3. Removes the HKCU\...\Run\SmoothScroll autostart value (unless
#      -KeepAutostart, which is useful for isolated testing).
#   4. Optionally removes the executable (-RemoveBinary). Only a known
#      SmoothScroll executable name (`smoothscroll-native.exe` or
#      `smoothscroll-app.exe`) is deleted; any other file name needs the
#      explicit -ForceRemoveBinary override.
#
# The script never touches other users, other installations (scratch deploy
# dirs under E:\SmoothScrollTest), or the repository.
#
# Usage:
#   PowerShell 5.1 (built into Windows) or PowerShell 7 (`pwsh`) works; the
#   -ExecutionPolicy Bypass is required when invoking from a WSL/UNC path.
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -WhatIf
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -KeepConfig
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -RemoveBinary
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -KeepAutostart -ExePath 'D:\test\app.exe' -ConfigDir 'D:\test\config' -BackupRoot 'D:\test\backups'
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -ConfigDir 'D:\portable\config' -ExePath 'D:\portable\smoothscroll-native.exe' -RemoveBinary -KeepAutostart
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -ConfigDir 'D:\test\config' -ExePath 'D:\test\renamed-test.exe' -RemoveBinary -ForceRemoveBinary
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -ConfigDir 'D:\test\stash' -ForceConfigDir -WhatIf
#   # non-interactive (Windows PowerShell 5.1 too; -Yes suppresses the confirmation prompt):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uninstall.ps1 -Yes
#
# Parameters:
#   -ConfigDir <path>    Config directory (default: %APPDATA%\SmoothScroll\SmoothScroll\config)
#                        Must carry strong SmoothScroll evidence: the default config
#                        path; OR `settings.json` whose parsed JSON object contains
#                        `settings_schema_version`. A mere `logs\smoothscroll.log`
#                        file or `SmoothScroll\config` ancestry is only weak evidence
#                        and requires the explicit -ForceConfigDir override (as does a
#                        non-standard/minimal test config).
#                        Paths are resolved through GetFinalPathNameByHandleW
#                        (junctions/symlinks/8.3 aliases) before validation, backup and
#                        deletion; backup paths are resolved the same way.
#                        OS/system roots (%SystemRoot%, %ProgramData%), %USERPROFILE% and
#                        the parent of %USERPROFILE% (e.g. C:\Users) are always refused.
#   -ExePath <path>      Installed exe (default: path parsed from the HKCU Run entry).
#                        Normalised before matching/removal (full path, quotes stripped,
#                        forward slashes -> backslash).
#   -BackupRoot <path>   Where to create the uninstall backup (default: sibling of ConfigDir)
#                        Must resolve outside -ConfigDir (a backup inside the removed
#                        tree is refused before any action).
#   -RunValue <name>     HKCU Run value name (default: SmoothScroll). Only names
#                        starting with `SmoothScroll` (e.g. SmoothScrollTest for
#                        isolated tests) are accepted unless -ForceRunValue is passed,
#                        so an unrelated autostart entry (e.g. OneDrive) is never
#                        touched by a typo. When the entry exists, its executable must
#                        be a known SmoothScroll exe name (or be overridden with
#                        -ForceRunValue) before it is stopped/removed.
#   -KeepConfig          Do not back up or remove the config directory
#   -KeepAutostart       Do not remove the HKCU Run entry (process stop stays scoped
#                        to -ExePath / the Run entry's exe path). The Run value is
#                        also kept by default when it points at a different exe
#                        than this uninstall target (e.g. a portable copy removed
#                        with -ExePath); pass -ForceRunValue to remove it anyway.
#   -RemoveBinary        Also delete the installed executable (default: keep). The
#                        resolved target must be a file named `smoothscroll-native.exe`
#                        or `smoothscroll-app.exe` (known SmoothScroll executable names);
#                        other names, directories and drive roots are refused.
#   -ForceRemoveBinary   Explicit override for -RemoveBinary: allow a non-standard
#                        executable file name (e.g. a renamed portable test build).
#                        Directories and drive roots are still refused.
#   -ForceConfigDir      Explicit override for -ConfigDir: accept a directory without
#                        the strong SmoothScroll evidence above (including weak
#                        log/ancestry-only candidates, or isolated/renamed portable
#                        configs). System/profile roots are still refused and the
#                        backup-inside-config check still applies.
#   -ForceRunValue       Explicit override for -RunValue: allow a non-SmoothScroll Run
#                        value name and skip the matched-exe name check. Only for
#                        isolated tests on an entry you verified yourself.
#   -Yes                 Skip the confirmation prompt (non-interactive). Unlike
#                        `-Confirm:$false`, this binds through `-File` in both
#                        Windows PowerShell 5.1 and PowerShell 7. -WhatIf still
#                        wins and only previews.
#   -WhatIf              Preview every action without changing anything
#   -Confirm:$false      Skip the confirmation prompt (PowerShell 7 `-File`; on
#                        Windows PowerShell 5.1 `-File` cannot bind it - use -Yes
#                        or `-Command "& '<script>' -Confirm:$false"`).
#
# Backup example:
#   %APPDATA%\SmoothScroll\SmoothScroll\config      -> removed
#   %APPDATA%\SmoothScroll\SmoothScroll\uninstall-backup-20261219-193000\  -> kept
#
# Safety:
#   * The config directory and backup location are validated before any action.
#   * -ConfigDir needs strong SmoothScroll evidence (the default config path, or
#     settings.json carrying settings_schema_version) unless -ForceConfigDir is
#     passed; logs\smoothscroll.log or SmoothScroll\config ancestry alone is weak
#     evidence and refused by default, so arbitrary folders (e.g. a project
#     containing logs/) are already refused before backup/delete.
#   * -ConfigDir/-BackupRoot (and the executable/run paths used for ownership
#     comparisons) are resolved to their real final paths via
#     GetFinalPathNameByHandleW (junctions/symlinks/8.3 aliases) before any
#     validation, backup or deletion, and the resolved config path is re-checked
#     immediately before Remove-Item.
#   * -RunValue must start with SmoothScroll unless -ForceRunValue is passed; an
#     existing Run entry whose exe is not a known SmoothScroll executable is not
#     stopped/removed without -ForceRunValue, so unrelated autostart entries are
#     left untouched.
#   * -RemoveBinary and process/Run actions refuse an arbitrary executable path:
#     the target must be a known SmoothScroll exe name (or the Run entry's target)
#     unless -ForceRemoveBinary / -ForceRunValue explicitly overrides it, and the
#     HKCU Run value is only removed when its resolved exe matches this target.
#     A bad target aborts before processes are stopped, the config is touched, or
#     the Run value is removed.
#   * The backup is verified (same relative file list, sizes and SHA-256; plus
#     settings.json / logs/ when the source had them) before the config is
#     removed. The Run value is removed only after a verified backup, so a
#     failed backup leaves config and autostart in place.
#   * Run-value ownership: the HKCU Run value is only removed when its exe is
#     the same file this invocation targets (derived from the Run entry itself,
#     or an explicit -ExePath that matches it). With an explicit -ExePath for a
#     portable/scratch install, the installed app's Run value is kept by default
#     (pass -ForceRunValue to remove it anyway), so a portable uninstall never
#     edits another installation's autostart.
#
# This script is intentionally not run by the build/deploy scripts.

[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'High')]
param(
    [string]$ConfigDir = (Join-Path $env:APPDATA 'SmoothScroll\SmoothScroll\config'),
    [string]$ExePath = '',
    [string]$BackupRoot = '',
    [string]$RunValue = 'SmoothScroll',
    [switch]$KeepConfig,
    [switch]$KeepAutostart,
    [switch]$RemoveBinary,
    [switch]$ForceRemoveBinary,
    [switch]$ForceConfigDir,
    [switch]$ForceRunValue,
    [switch]$Yes
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
# `$PSStyle` exists in PowerShell 7.2+ only; Windows PowerShell 5.1 (shipped
# with Windows 10/11) must not fail at startup.
if ($null -ne (Get-Variable -Name PSStyle -ErrorAction SilentlyContinue)) {
    $PSStyle.OutputRendering = 'PlainText'
}
# -Yes is the shell-agnostic non-interactive switch: it must work through
# `-File` in Windows PowerShell 5.1, where `-Confirm:$false` cannot be bound
# (the string '$false' is not a SwitchParameter). -WhatIf still previews.
if ($Yes) {
    $ConfirmPreference = 'None'
}

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
# Distribution exe name plus the cargo bin name (`smoothscroll-app.exe`, used by
# dev/scratch builds). -RemoveBinary only deletes one of these unless the
# caller explicitly passes -ForceRemoveBinary.
$KnownExeNames = @('smoothscroll-native.exe', 'smoothscroll-app.exe')

# Real-path resolution (GetFinalPathNameByHandleW) for ConfigDir/BackupRoot and
# ownership comparisons, mirroring scripts/install-path-guard.ps1. Walks to the
# longest existing ancestor so non-existing backup dirs still resolve their real
# parent (junctions/symlinks/8.3 aliases), then appends the normalized tail.
if (-not ("SsUninstallPathGuard" -as [type])) {
    Add-Type @"
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
public static class SsUninstallPathGuard {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(IntPtr h, StringBuilder buf, uint len, uint flags);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr h);
    private static readonly IntPtr InvalidHandle = new IntPtr(-1);

    public static string RealPath(string path) {
        if (string.IsNullOrWhiteSpace(path)) return "";
        string input = path.Trim();
        string full;
        try { full = Path.GetFullPath(input); } catch { return input; }
        string cur = full;
        string tail = "";
        for (int depth = 0; depth < 128; depth++) {
            IntPtr h = CreateFileW(cur, 0, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero);
            if (h != InvalidHandle) {
                StringBuilder sb = new StringBuilder(2048);
                uint n = GetFinalPathNameByHandleW(h, sb, (uint)sb.Capacity, 0);
                CloseHandle(h);
                if (n > 0 && n < (uint)sb.Capacity) {
                    string real = sb.ToString();
                    if (real.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) {
                        real = @"\\" + real.Substring(8);
                    } else if (real.StartsWith(@"\\?\")) {
                        real = real.Substring(4);
                    }
                    if (tail.Length == 0) return real;
                    return Path.Combine(real, tail);
                }
            }
            string parent = Path.GetDirectoryName(cur);
            if (string.IsNullOrEmpty(parent) || string.Equals(parent, cur, StringComparison.OrdinalIgnoreCase)) {
                return full;
            }
            string leaf = Path.GetFileName(cur);
            tail = tail.Length == 0 ? leaf : Path.Combine(leaf, tail);
            cur = parent;
        }
        return full;
    }
}
"@
}
function Get-SsUninstallRealPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return '' }
    return [SsUninstallPathGuard]::RealPath($path)
}

# Restrict which Run value names the uninstaller is willing to read/stop/remove.
# A typo such as `-RunValue OneDrive` must never target an unrelated autostart
# entry; isolated tests use a SmoothScroll-prefixed value (or -ForceRunValue).
$RunValue = ([string]$RunValue).Trim()
if ([string]::IsNullOrWhiteSpace($RunValue)) {
    throw "Refusing: -RunValue must not be empty"
}
if ((-not $ForceRunValue) -and ($RunValue -notmatch '^SmoothScroll[A-Za-z0-9._-]*$')) {
    throw "Refusing -RunValue '$RunValue': only SmoothScroll* Run value names are handled by default (use -ForceRunValue only for an isolated entry you verified)."
}

function Get-RunEntry {
    try {
        return (Get-ItemProperty -Path $runKey -Name $RunValue -ErrorAction Stop).$RunValue
    } catch {
        return $null
    }
}

function Get-ExeFromRunEntry([string]$entry) {
    if ([string]::IsNullOrWhiteSpace($entry)) { return '' }
    $trimmed = $entry.Trim()
    $m = [regex]::Match($trimmed, '^"([^"]+)"')
    if ($m.Success) { return $m.Groups[1].Value.Trim() }
    # Unquoted entry (the app always writes a quoted path, but a hand-edited or
    # legacy Run value may be an unquoted path with spaces followed by switches):
    # pick the longest whitespace-separated prefix that exists as a file, then
    # fall back to the last `...\.exe` prefix before whitespace/end, then the
    # first token.
    $tokens = @($trimmed -split '\s+')
    for ($i = $tokens.Count; $i -ge 1; $i--) {
        $candidate = ($tokens[0..($i - 1)] -join ' ')
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    $exeMatch = [regex]::Match($trimmed, '^(?<path>.+\.exe)(?=$|\s)', [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
    if ($exeMatch.Success) { return $exeMatch.Groups['path'].Value.Trim() }
    return $tokens[0]
}

function ConvertTo-NormalizedPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return '' }
    $p = $path.Trim()
    if ($p.Length -ge 2 -and $p.StartsWith('"') -and $p.EndsWith('"')) {
        $p = $p.Substring(1, $p.Length - 2).Trim()
    }
    $p = $p -replace '/', '\'
    try {
        $full = [System.IO.Path]::GetFullPath($p)
        return Get-SsUninstallRealPath $full
    } catch { return $p }
}

# Relative-path + size + SHA-256 manifest for a directory tree, used to prove a
# backup is a complete copy of the config directory (not just "some entries").
function Get-FileManifest([string]$root) {
    $base = $root.TrimEnd('\')
    $entries = @()
    foreach ($f in @(Get-ChildItem -LiteralPath $base -Recurse -Force -File -ErrorAction SilentlyContinue)) {
        $rel = $f.FullName.Substring($base.Length).TrimStart('\')
        $hash = ''
        try {
            $hash = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256 -ErrorAction Stop).Hash
        } catch {
            $hash = 'UNREADABLE'
        }
        $entries += "$rel|$($f.Length)|$hash"
    }
    return @($entries | Sort-Object)
}

# Returns a list of problems (empty when the backup matches the source). The
# explicit settings.json/logs checks make the failure message actionable; the
# manifest comparison catches truncated/missing/extra files.
function Test-BackupComplete([string]$sourceDir, [string]$backupDir) {
    $problems = @()
    $hadSettings = Test-Path -LiteralPath (Join-Path $sourceDir 'settings.json') -PathType Leaf
    $hadLogs = Test-Path -LiteralPath (Join-Path $sourceDir 'logs') -PathType Container
    if ($hadSettings -and -not (Test-Path -LiteralPath (Join-Path $backupDir 'settings.json') -PathType Leaf)) {
        $problems += 'settings.json is missing from the backup'
    }
    if ($hadLogs -and -not (Test-Path -LiteralPath (Join-Path $backupDir 'logs') -PathType Container)) {
        $problems += 'logs/ is missing from the backup'
    }
    $src = @(Get-FileManifest $sourceDir)
    $dst = @(Get-FileManifest $backupDir)
    if ($src.Count -ne $dst.Count) {
        $problems += "file count differs (source $($src.Count), backup $($dst.Count))"
    } else {
        for ($i = 0; $i -lt $src.Count; $i++) {
            if ($src[$i] -cne $dst[$i]) {
                $rel = ($src[$i] -split '\|', 2)[0]
                $problems += "file differs: $rel"
                if ($problems.Count -ge 5) { break }
            }
        }
    }
    return $problems
}

function Get-TargetProcesses([string]$exe) {
    # Process stop is ALWAYS scoped to an exact executable path. Without one we
    # do not guess by process name (that could kill a portable/scratch copy or
    # another installation).
    if ([string]::IsNullOrWhiteSpace($exe)) { return @() }
    $exe = ConvertTo-NormalizedPath $exe
    $name = [System.IO.Path]::GetFileName($exe)
    # Scope-local only: on Windows PowerShell 5.1 -WhatIf propagates into the
    # CimCmdlets module import and prints "WhatIf: ... Set alias" noise for
    # gcim/scim/...; the caller's ShouldProcess preview is unaffected.
    $WhatIfPreference = $false
    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    return @($all | Where-Object {
        if ($_.Name -ine $name -or [string]::IsNullOrWhiteSpace([string]$_.ExecutablePath)) { return $false }
        $procExe = [string]$_.ExecutablePath
        if ($procExe -ieq $exe) { return $true }
        try { return (ConvertTo-NormalizedPath $procExe) -ieq $exe } catch { return $false }
    })
}

"== SmoothScroll uninstall =="
"config dir : $ConfigDir"

$explicitExe = -not [string]::IsNullOrWhiteSpace($ExePath)
$runEntry = Get-RunEntry
$runRawExe = Get-ExeFromRunEntry ([string]$runEntry)
$runExe = ConvertTo-NormalizedPath $runRawExe
"autostart  : $(if ($runEntry) { "[$runEntry]" } else { '(none)' }) (value: $RunValue)"
if ($runEntry) { "run exe    : $(if ($runExe) { $runExe } else { '(could not parse a path from the Run entry)' })" }
if ($runEntry -and -not $ForceRunValue) {
    $runExeLeaf = ''
    if ($runExe) { $runExeLeaf = [System.IO.Path]::GetFileName($runExe) }
    $runEntryKnown = ($runExeLeaf -ne '' -and ($KnownExeNames -contains $runExeLeaf))
    # The Run entry is acted on when the exe path is derived from it (no
    # explicit -ExePath) or when the autostart value would be removed.
    if (-not $runEntryKnown -and ((-not $explicitExe) -or (-not $KeepAutostart))) {
        $what = if ($runExe) { "points to '$runExe'" } else { "has no parsable executable path" }
        throw "Refusing Run entry '$RunValue' ($what): it is not a known SmoothScroll executable ($($KnownExeNames -join ', ')). Refusing to stop/derive/remove an unrelated Run entry; pass -ForceRunValue only if you verified it is a SmoothScroll entry."
    }
}
if ($runEntry -and $ForceRunValue) {
    "override   : -ForceRunValue set (Run entry name/exe name not restricted)"
}
$exeSource = ''
if ($ExePath) {
    $exeSource = '-ExePath'
} elseif ($runExe) {
    $ExePath = $runExe
    $exeSource = "Run entry '$RunValue'"
}
if ($ExePath) {
    $ExePath = ConvertTo-NormalizedPath $ExePath
    "exe        : $ExePath (from $exeSource)"
} else {
    "exe        : (not determined; pass -ExePath for binary removal)"
}
# Run-value ownership: only remove the autostart value when it points at the
# same exe this invocation targets (or the caller explicitly overrides with
# -ForceRunValue). An explicit -ExePath for a portable/scratch copy must not
# delete the installed app's autostart entry.
$runValueMatchesTarget = $false
if ($runEntry -and $runExe -and $ExePath) {
    $runValueMatchesTarget = ($runExe -ieq $ExePath)
}
$keepRunForOtherInstall = $runEntry -and (-not $KeepAutostart) -and (-not $ForceRunValue) -and (-not $runValueMatchesTarget)
if ($runEntry -and $keepRunForOtherInstall) {
    "run value  : points to '$runExe' (not this target); keeping it (pass -ForceRunValue to remove it anyway)"
}

# --- validate the config directory and backup location BEFORE any action -------------
# Refuse suspicious / non-config targets and backups inside the removed tree
# up front, so a bad option aborts before processes are stopped or the Run
# value is removed.
$resolvedCfg = Get-SsUninstallRealPath ([System.IO.Path]::GetFullPath($ConfigDir))
$cfgTrim = $resolvedCfg.TrimEnd('\')
$driveRoot = [System.IO.Path]::GetPathRoot($resolvedCfg)
if ([string]::IsNullOrWhiteSpace($resolvedCfg) -or $resolvedCfg.Length -lt 8 -or $cfgTrim -ieq $driveRoot.TrimEnd('\')) {
    throw "Refusing to operate on suspicious config directory: '$resolvedCfg'"
}
$defaultCfg = ''
if (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
    $defaultCfg = (Get-SsUninstallRealPath ([System.IO.Path]::GetFullPath((Join-Path $env:APPDATA 'SmoothScroll\SmoothScroll\config')))).TrimEnd('\')
}
# Explicitly refuse OS/system and user-profile roots: heuristics like "contains
# a logs directory" would otherwise accept `C:\Windows` (it has `C:\Windows\Logs`)
# or a user profile that happens to contain `logs`/`settings.json`.
$denyTrees = @()
$denyExact = @()
foreach ($varName in @('SystemRoot', 'windir', 'ProgramData')) {
    $val = [Environment]::GetEnvironmentVariable($varName)
    if (-not [string]::IsNullOrWhiteSpace($val)) {
        $denyTrees += ([System.IO.Path]::GetFullPath($val)).TrimEnd('\')
    }
}
foreach ($varName in @('ProgramFiles', 'ProgramFiles(x86)', 'SystemDrive')) {
    $val = [Environment]::GetEnvironmentVariable($varName)
    if (-not [string]::IsNullOrWhiteSpace($val)) {
        $denyExact += ([System.IO.Path]::GetFullPath($val)).TrimEnd('\')
    }
}
if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
    $profileTrim = ([System.IO.Path]::GetFullPath($env:USERPROFILE)).TrimEnd('\')
    $denyExact += $profileTrim
    $denyExact += (Split-Path -Parent $profileTrim)
}
$isDeniedSystemPath = $false
foreach ($denyRoot in $denyTrees) {
    if ($denyRoot -and ($cfgTrim -ieq $denyRoot -or $cfgTrim.StartsWith($denyRoot + '\', [System.StringComparison]::OrdinalIgnoreCase))) {
        $isDeniedSystemPath = $true
        break
    }
}
if (-not $isDeniedSystemPath) {
    foreach ($denyRoot in $denyExact) {
        if ($denyRoot -and $cfgTrim -ieq $denyRoot) { $isDeniedSystemPath = $true; break }
    }
}
if ($isDeniedSystemPath) {
    throw "Refusing to operate on system/user-profile directory '$resolvedCfg' (not a SmoothScroll config directory); pass the app's config directory, e.g. '$defaultCfg'"
}
$cfgLeaf = [System.IO.Path]::GetFileName($cfgTrim)
# Require strong evidence that this really is a SmoothScroll config directory:
# a plain `config` folder or any folder with a `logs` directory (e.g. a project
# tree) is no longer enough to authorize a recursive backup+delete.
$cfgEvidence = ''
if ($defaultCfg -ne '' -and $cfgTrim -ieq $defaultCfg) {
    $cfgEvidence = 'default config directory'
}
if ($cfgEvidence -eq '') {
    $settingsPath = Join-Path $cfgTrim 'settings.json'
    if (Test-Path -LiteralPath $settingsPath -PathType Leaf) {
        try {
            $parsedSettings = Get-Content -LiteralPath $settingsPath -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
            if ($null -ne $parsedSettings -and ($parsedSettings.PSObject.Properties.Name -contains 'settings_schema_version')) {
                $cfgEvidence = 'settings.json carries settings_schema_version'
            }
        } catch { }
    }
}
$weakEvidence = @()
if ($cfgEvidence -eq '') {
    $smoothLog = Join-Path $cfgTrim 'logs\smoothscroll.log'
    if (Test-Path -LiteralPath $smoothLog -PathType Leaf) {
        $weakEvidence += 'logs\smoothscroll.log exists'
    }
    $parentLeaf = Split-Path -Leaf (Split-Path -Parent $cfgTrim)
    if (($cfgLeaf -ieq 'config') -and ($parentLeaf -ieq 'SmoothScroll')) {
        $weakEvidence += 'SmoothScroll\config ancestry'
    }
}
if ($cfgEvidence -eq '' -and $ForceConfigDir) {
    $cfgEvidence = '-ForceConfigDir override'
}
if ($cfgEvidence -eq '') {
    $weakNote = ''
    if ($weakEvidence.Count -gt 0) {
        $weakNote = " (weak evidence only: $($weakEvidence -join ', '); -ForceConfigDir is required for weak candidates)"
    }
    throw "Refusing: '$resolvedCfg' does not contain strong SmoothScroll config evidence (expected the default config path, or settings.json with settings_schema_version)$weakNote. The directory was NOT backed up or removed; pass -ForceConfigDir only if you are sure it is a SmoothScroll config directory."
}
"config check: $cfgEvidence"
if ($weakEvidence.Count -gt 0 -and $cfgEvidence -eq '-ForceConfigDir override') {
    "warning    : -ForceConfigDir override for weak evidence ($($weakEvidence -join ', ')); SmoothScroll config evidence not verified"
} elseif ($ForceConfigDir -and ($cfgEvidence -eq '-ForceConfigDir override')) {
    "warning    : -ForceConfigDir override (SmoothScroll config evidence not verified)"
}
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$backupDir = ''
if (-not $KeepConfig) {
    $backupParent = ''
    if ($BackupRoot) {
        $backupParent = Get-SsUninstallRealPath ([System.IO.Path]::GetFullPath($BackupRoot))
    } else {
        $backupParent = Split-Path -Parent $cfgTrim
    }
    $backupDir = Join-Path $backupParent "uninstall-backup-$stamp"
    # Never reuse a pre-existing directory: Copy-Item into an old backup would
    # blend files from two runs and weaken the verification below.
    $n = 1
    while (Test-Path -LiteralPath $backupDir) {
        $backupDir = Join-Path $backupParent "uninstall-backup-$stamp-$n"
        $n++
    }
    $cfgPrefix = $cfgTrim + '\'
    $backupTrim = (Get-SsUninstallRealPath ([System.IO.Path]::GetFullPath($backupDir))).TrimEnd('\')
    if ($backupTrim -ieq $cfgTrim -or $backupTrim.StartsWith($cfgPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing: backup directory '$backupDir' (resolved '$backupTrim') would be inside the config directory '$cfgTrim'; pass a -BackupRoot outside the config directory"
    }
}

# --- validate the executable target BEFORE any action --------------------------------
# A bad -RemoveBinary/-ExePath target must not stop processes or touch config/Run
# first. Known SmoothScroll executable names only, unless -ForceRemoveBinary;
# directories and drive roots are always refused.
if ($ExePath) {
    $exeTrim = $ExePath.TrimEnd('\')
    $exeRoot = [System.IO.Path]::GetPathRoot($ExePath)
    $exeRootTrim = ''
    if ($exeRoot) { $exeRootTrim = $exeRoot.TrimEnd('\') }
    $exeLeaf = [System.IO.Path]::GetFileName($exeTrim)
    if ([string]::IsNullOrWhiteSpace($exeLeaf) -or ($exeRootTrim -ne '' -and $exeTrim -ieq $exeRootTrim)) {
        throw "Refusing: exe path '$ExePath' resolves to a drive root, not an executable file"
    }
    if (Test-Path -LiteralPath $ExePath -PathType Container) {
        throw "Refusing: exe path '$ExePath' is a directory, not an executable file"
    }
    if ($RemoveBinary -and -not $ForceRemoveBinary -and ($KnownExeNames -notcontains $exeLeaf)) {
        throw "Refusing to delete '$ExePath' (from $exeSource): '$exeLeaf' is not a known SmoothScroll executable name ($($KnownExeNames -join ', ')). Pass -ForceRemoveBinary only if you really intend to remove that file; run without -RemoveBinary to remove only config/autostart."
    }
    # Process/Run actions need target ownership evidence too: only known
    # SmoothScroll executable names (or the Run entry that pointed here) may be
    # stopped/acted on without an explicit override.
    if (($KnownExeNames -notcontains $exeLeaf) -and (-not $ForceRemoveBinary) -and (-not $ForceRunValue)) {
        throw "Refusing process/Run actions for '$ExePath' (from $exeSource): '$exeLeaf' is not a known SmoothScroll executable name ($($KnownExeNames -join ', ')). Pass -ForceRemoveBinary only if you verified this target, or -KeepConfig/-KeepAutostart with no process action."
    }
}

# --- 1. stop the runtime and its UI child ---------------------------------------------
$targets = @(Get-TargetProcesses $ExePath)
if (-not $ExePath) {
    "processes  : skipped (exe path unknown; pass -ExePath; never stop by process name)"
} elseif ($targets.Count -eq 0) {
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

# --- 2. backup + remove config dir (settings, logs, backups) --------------------------
if ($KeepConfig) {
    "config     : kept (-KeepConfig); no backup, nothing removed"
} elseif (-not (Test-Path -LiteralPath $resolvedCfg)) {
    "config     : not present ($resolvedCfg)"
} else {
    if ($PSCmdlet.ShouldProcess($resolvedCfg, "Back up to $backupDir and remove")) {
        New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
        Get-ChildItem -LiteralPath $resolvedCfg -Force | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $backupDir -Recurse -Force
        }
        $copied = @(Get-ChildItem -LiteralPath $backupDir -Force)
        "backup     : $backupDir ($($copied.Count) top-level item(s))"
        # Defence in depth: never remove the config dir if the backup ended up
        # inside it, and re-resolve all paths (junctions/reparse points may have
        # changed) immediately before deletion.
        $cfgPrefix = $cfgTrim + '\'
        $backupTrim = (Get-SsUninstallRealPath ([System.IO.Path]::GetFullPath($backupDir))).TrimEnd('\')
        if ($backupTrim -ieq $cfgTrim -or $backupTrim.StartsWith($cfgPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Refusing to remove '$resolvedCfg': backup '$backupDir' (resolved '$backupTrim') is inside it"
        }
        $resolvedCfgNow = (Get-SsUninstallRealPath $resolvedCfg).TrimEnd('\')
        if ($resolvedCfgNow -ine $cfgTrim) {
            throw "Refusing to remove '$resolvedCfg': path now resolves to '$resolvedCfgNow' (reparse target changed since validation)"
        }
        # Stronger than "some entries exist": require the same relative file
        # list/sizes/SHA-256 and settings.json/logs when the source had them.
        $backupProblems = @(Test-BackupComplete $resolvedCfg $backupTrim)
        if ($backupProblems.Count -gt 0) {
            throw "Backup verification failed for '$resolvedCfg' -> '$backupTrim': $($backupProblems -join '; '). The config directory was NOT removed and the autostart entry was NOT changed."
        }
        Remove-Item -LiteralPath $resolvedCfgNow -Recurse -Force
        "config     : removed"
        "backup     : verified (relative file list, sizes and SHA-256 match the source; settings.json/logs preserved when present)"
    } else {
        "config     : would back up to $backupDir and remove (preview only)"
    }
}

# --- 3. remove the HKCU Run autostart value (unless -KeepAutostart) -------------------
# After the config backup/removal: if the backup fails, autostart still points
# at the exe so the user can retry instead of being left with a half-removed
# state.
if ($KeepAutostart) {
    "autostart  : kept (-KeepAutostart); Run value '$RunValue' left untouched"
} elseif ($keepRunForOtherInstall) {
    "autostart  : kept (Run value '$RunValue' points to '$runExe', not this target '$ExePath'); pass -ForceRunValue to remove it anyway"
} elseif ($null -ne $runEntry) {
    if (-not $runValueMatchesTarget -and -not $ForceRunValue) {
        "autostart  : kept (Run value '$RunValue' points to '$runExe', which does not match target '$ExePath'; pass -ForceRunValue to remove it anyway)"
    } elseif ($PSCmdlet.ShouldProcess("HKCU\Software\Microsoft\Windows\CurrentVersion\Run\$RunValue", 'Remove autostart entry')) {
        Remove-ItemProperty -Path $runKey -Name $RunValue -ErrorAction Stop
        "autostart  : removed ($RunValue)"
    }
} else {
    "autostart  : nothing to remove ($RunValue)"
}

# --- 4. optional binary removal --------------------------------------------------------
if ($RemoveBinary) {
    if (-not $ExePath) {
        "binary     : skipped (exe path unknown; pass -ExePath)"
    } elseif (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        "binary     : not found ($ExePath)"
    } else {
        if ($ForceRemoveBinary -and ($KnownExeNames -notcontains $exeLeaf)) {
            "binary     : -ForceRemoveBinary override for non-standard name '$exeLeaf'"
        }
        $stillRunning = @(Get-TargetProcesses $ExePath)
        if ($stillRunning.Count -gt 0 -and -not $WhatIfPreference) {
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
