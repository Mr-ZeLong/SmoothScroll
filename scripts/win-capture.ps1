# SmoothScroll — capture the Windows desktop (and optionally one process's window).
#
# Runs on Windows via PowerShell 7 (pwsh) or Windows PowerShell 5.1. Invoked from
# WSL by scripts/run-on-windows.sh:
#   pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File <this.ps1> `
#        -OutDir 'C:\Temp\SmoothScrollTest\shots' -Tag hello -ProcessId 1234 `
#        -ExePath 'C:\Temp\SmoothScrollTest\hello\smoothscroll-app.exe'
#
# Outputs (plain `key=value` lines, UTF-8):
#   full=<path> size=<W>x<H> origin=<l>,<t> foreground=[<title>]
#   proc pid=<n> name=<name> hwnd=<n> rect=l,t,r,b wsMB=<n> privateMB=<n> title=[...]
#   window=<path> size=<W>x<H>         (cropped to the process's main window, if found)
#   note=...                           (selection diagnostics: fallback sibling,
#                                       ambiguous same-name candidates, ignored PID)
#
# Stale `<Tag>-full.png` / `<Tag>-window.png` files in -OutDir are removed
# before capturing, so a copy step can never pick up an image from an earlier
# run. Without -FullOnly, the script exits non-zero when no matching window is
# found (or its rect is unusable) instead of reporting success with only a
# desktop screenshot; -FullOnly is the explicit desktop-only mode (tray-only /
# --minimized runs pass it from run-on-windows.sh).
#
# `-ProcessId` may be the tray runtime (which has no window): the on-demand UI
# child runs the same executable and is selected as a fallback by exact path.
# `-ExePath` (passed by run-on-windows.sh) pins the expected executable, so the
# requested PID and window candidates are verified by ExecutablePath instead of
# trusting a bare process name. Without `-ExePath`, a same-name fallback is used
# only as a last resort and is reported via a `note=` line as ambiguous. When
# several window-owning candidates match, the largest working set is chosen and
# a `note=` line lists the PIDs considered.
#
# The full capture covers the union of all monitors (SystemInformation.VirtualScreen),
# so a window on a secondary monitor is captured/cropped correctly; the cropped
# window rectangle is clamped to the virtual desktop.
#
# `-Tag` must be a safe single filename component ([A-Za-z0-9._-], not . or ..)
# and must not start with '-' (it is passed as a PowerShell option value).
# `-OutDir` defaults to `%TEMP%\SmoothScrollTest\shots`; run-on-windows.sh always
# passes `<deploy-dir>\shots`. (The old `E:\SmoothScrollTest\shots` default was
# machine-specific.)
#
# NOTE: CopyFromScreen captures physical pixels. A non-DPI-aware process (e.g. a
# console probe) sees virtualized coordinates; eframe/winit windows are DPI-aware,
# and the process is switched to PerMonitorV2 awareness below before capture.

param(
    [string]$OutDir = (Join-Path ([System.IO.Path]::GetTempPath()) 'SmoothScrollTest\shots'),
    [string]$Tag = "hello",
    [string]$ProcessName = "hello",
    [int]$ProcessId = 0,
    [string]$ExePath = "",
    [switch]$FullOnly
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
if ($null -ne (Get-Variable -Name PSStyle -ErrorAction SilentlyContinue)) {
    $PSStyle.OutputRendering = "PlainText"
}

# Validate caller-supplied values before touching the filesystem.
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    throw "OutDir must not be empty"
}
if ([string]::IsNullOrWhiteSpace($Tag) -or $Tag -notmatch '^[A-Za-z0-9._-]+$' -or $Tag -eq '.' -or $Tag -eq '..' -or $Tag.StartsWith('-')) {
    throw "Refusing: -Tag must be a safe single filename component ([A-Za-z0-9._-], not . or .., not starting with '-'): '$Tag'"
}
if ($ProcessId -le 0 -and [string]::IsNullOrWhiteSpace($ProcessName) -and [string]::IsNullOrWhiteSpace($ExePath)) {
    throw "Pass -ProcessId, -ExePath or -ProcessName"
}
if ($ProcessName -match '[*?\[\]]') {
    throw "Refusing: -ProcessName must not contain wildcard characters: '$ProcessName'"
}

function ConvertTo-NormalizedPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return '' }
    $p = $path.Trim()
    if ($p.Length -ge 2 -and $p.StartsWith('"') -and $p.EndsWith('"')) {
        $p = $p.Substring(1, $p.Length - 2).Trim()
    }
    $p = $p -replace '/', '\'
    try { return [System.IO.Path]::GetFullPath($p) } catch { return $p }
}

function ConvertTo-WqlString([string]$value) {
    # WQL string literal: escape backslashes and single quotes with `\`
    # (SQL-style `''` doubling does NOT work in WQL). Windows file names cannot
    # contain a backslash or double quote, so this is sufficient for Name=.
    return "'" + ($value -replace '\\', '\\' -replace "'", "\'") + "'"
}

function Get-ExecutablePathForPid([int]$procId) {
    try {
        $cim = @(Get-CimInstance Win32_Process -Filter "ProcessId=$procId" -ErrorAction SilentlyContinue)
        if ($cim.Count -eq 1 -and -not [string]::IsNullOrWhiteSpace([string]$cim[0].ExecutablePath)) {
            return [string]$cim[0].ExecutablePath
        }
    } catch {}
    try {
        $gp = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if ($gp) { return [string]$gp.Path }
    } catch {}
    return ''
}

$expectedExe = ConvertTo-NormalizedPath $ExePath

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

if (-not ("SsCaptureWin" -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class SsCaptureWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, System.Text.StringBuilder s, int n);
    public static string ForegroundTitle() {
        var sb = new System.Text.StringBuilder(512);
        GetWindowText(GetForegroundWindow(), sb, sb.Capacity);
        return sb.ToString();
    }
}
"@
}

# Match the physical-pixel desktop (the app is PerMonitorV2): without this the
# crop rect and full-screen bitmap use different DPI spaces at non-100% scaling.
[void][SsCaptureWin]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
# Remove outputs from an earlier run first: a failed/partial capture must not
# leave a stale -window.png behind for a caller to copy as fresh evidence.
foreach ($staleName in @("$Tag-full.png", "$Tag-window.png")) {
    $stalePath = Join-Path $OutDir $staleName
    if (Test-Path -LiteralPath $stalePath) {
        Remove-Item -LiteralPath $stalePath -Force -ErrorAction SilentlyContinue
        if (Test-Path -LiteralPath $stalePath) {
            throw "Could not remove stale capture output '$stalePath'"
        }
    }
}
# Capture every monitor (VirtualScreen == PrimaryScreen.Bounds on a single-monitor
# setup, so existing single-display behavior is unchanged).
$vs = [System.Windows.Forms.SystemInformation]::VirtualScreen
if ($vs.Width -le 0 -or $vs.Height -le 0) {
    throw "No usable screen bounds (virtual screen $($vs.Width)x$($vs.Height))"
}
$bmp = New-Object System.Drawing.Bitmap $vs.Width, $vs.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($vs.Location, [System.Drawing.Point]::Empty, $vs.Size)
$full = Join-Path $OutDir "$Tag-full.png"
$bmp.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
$fg = [SsCaptureWin]::ForegroundTitle()
"full=$full size=$($vs.Width)x$($vs.Height) origin=$($vs.Left),$($vs.Top) foreground=[$fg]"

$proc = $null
$requested = $null
if ($ProcessId -gt 0) {
    # The tray runtime has no main window: the on-demand UI child is a separate
    # process running the same executable. If the requested PID has no window (or
    # belongs to a different exe than -ExePath), fall back to a sibling process
    # owning a visible main window, verified by exact executable path.
    $requested = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    $requestedExe = Get-ExecutablePathForPid $ProcessId
    $pidMatchesExe = ($expectedExe -eq '') -or ($requestedExe -eq '') -or ($requestedExe -ieq $expectedExe)
    if ($requested -and $requested.MainWindowHandle -ne 0 -and $pidMatchesExe) {
        $proc = $requested
    } else {
        $exe = $expectedExe
        if (-not $exe) { $exe = $requestedExe }
        $siblings = @()
        if ($exe) {
            $exeName = [System.IO.Path]::GetFileName($exe)
            $siblings = @(Get-CimInstance Win32_Process -Filter ("Name=" + (ConvertTo-WqlString $exeName)) -ErrorAction SilentlyContinue |
                Where-Object { $_.ExecutablePath -ieq $exe -and [int]$_.ProcessId -ne $ProcessId } |
                ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue } |
                Where-Object { $_ -and $_.MainWindowHandle -ne 0 })
        }
        $nameOnlyFallback = $false
        if ($siblings.Count -eq 0 -and $requested -and -not $expectedExe) {
            # Last resort only when the expected exe path is unknown: same process
            # name with a main window. Reported as ambiguous: it may be another
            # installation (e.g. the installed app vs a scratch deploy).
            $siblings = @(Get-Process -Name $requested.ProcessName -ErrorAction SilentlyContinue |
                Where-Object { $_.MainWindowHandle -ne 0 -and $_.Id -ne $ProcessId })
            if ($siblings.Count -gt 0) { $nameOnlyFallback = $true }
        }
        $proc = $siblings | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
        if ($proc) {
            if ($nameOnlyFallback) {
                "note=requested pid $ProcessId has no usable main window; using process name '$($requested.ProcessName)' pid $($proc.Id) (exe path unknown; not path-verified)"
            } else {
                "note=requested pid $ProcessId has no usable main window; using same-exe UI child pid $($proc.Id)"
            }
        } elseif ($requested -and -not $pidMatchesExe) {
            "note=requested pid $ProcessId belongs to '$requestedExe', not expected '$expectedExe'; ignored"
        }
    }
} else {
    $candidates = @()
    if ($expectedExe) {
        $exeName = [System.IO.Path]::GetFileName($expectedExe)
        $candidates = @(Get-CimInstance Win32_Process -Filter ("Name=" + (ConvertTo-WqlString $exeName)) -ErrorAction SilentlyContinue |
            Where-Object { $_.ExecutablePath -ieq $expectedExe } |
            ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue } |
            Where-Object { $_ -and $_.MainWindowHandle -ne 0 })
    } else {
        $candidates = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue |
            Where-Object { $_.MainWindowHandle -ne 0 })
    }
    $sorted = @($candidates | Sort-Object WorkingSet64 -Descending)
    if ($sorted.Count -gt 1) {
        "note=multiple processes with a main window match (pids $($sorted | ForEach-Object { $_.Id } -join ',')); selected pid $($sorted[0].Id) by working set"
    }
    if ($sorted.Count -gt 0) { $proc = $sorted[0] }
}

$windowSaved = $false
if ($proc) {
    $r = New-Object SsCaptureWin+RECT
    [void][SsCaptureWin]::GetWindowRect($proc.MainWindowHandle, [ref]$r)
    $w = $r.Right - $r.Left
    $h = $r.Bottom - $r.Top
    $ws = [math]::Round($proc.WorkingSet64 / 1MB, 1)
    $priv = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
    "proc pid=$($proc.Id) name=$($proc.ProcessName) hwnd=$($proc.MainWindowHandle) rect=$($r.Left),$($r.Top),$($r.Right),$($r.Bottom) wsMB=$ws privateMB=$priv title=[$($proc.MainWindowTitle)]"
    # Clamp the window rect to the virtual desktop and rebase to bitmap coordinates.
    $left = [Math]::Max($vs.Left, $r.Left)
    $top = [Math]::Max($vs.Top, $r.Top)
    $right = [Math]::Min($vs.Right, $r.Right)
    $bottom = [Math]::Min($vs.Bottom, $r.Bottom)
    $cw = $right - $left
    $ch = $bottom - $top
    if (-not $FullOnly -and $cw -gt 0 -and $ch -gt 0) {
        $rx = $left - $vs.Left
        $ry = $top - $vs.Top
        $rect = New-Object System.Drawing.Rectangle $rx, $ry, $cw, $ch
        $crop = $bmp.Clone($rect, $bmp.PixelFormat)
        $windowPath = Join-Path $OutDir "$Tag-window.png"
        $crop.Save($windowPath, [System.Drawing.Imaging.ImageFormat]::Png)
        $crop.Dispose()
        $windowSaved = $true
        "window=$windowPath size=${cw}x${ch}"
    }
} else {
    "proc=none (no running process with a main window: pid=$ProcessId exe=[$expectedExe] name=$ProcessName)"
}

$g.Dispose()
$bmp.Dispose()

if (-not $FullOnly -and -not $windowSaved) {
    if ($proc) {
        throw "Window capture failed: process pid=$($proc.Id) has no usable on-screen window rect (use -FullOnly for a desktop-only capture)"
    }
    throw "No matching window found (pid=$ProcessId exe=[$expectedExe] name=$ProcessName); only the full desktop was captured. Pass -FullOnly to allow a desktop-only capture."
}
