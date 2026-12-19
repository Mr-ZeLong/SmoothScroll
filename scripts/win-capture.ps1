# SmoothScroll — capture the Windows desktop (and optionally one process's window).
#
# Runs on Windows via PowerShell 7 (pwsh). Invoked from WSL by scripts/run-on-windows.sh:
#   pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File <this.ps1> `
#        -OutDir 'E:\SmoothScrollTest\shots' -Tag hello -ProcessId 1234
#
# Outputs (plain `key=value` lines, UTF-8):
#   full=<path> size=<W>x<H> foreground=[<title>]
#   proc pid=<n> name=<name> hwnd=<n> rect=l,t,r,b wsMB=<n> privateMB=<n> title=[...]
#   window=<path> size=<W>x<H>         (cropped to the process's main window, if found)
#
# NOTE: the Windows desktop here is 3840x2160 @ 175% scaling; CopyFromScreen captures
# physical pixels. A non-DPI-aware process (e.g. the console winapi-check.exe) sees
# virtualized coordinates (2194x1234); eframe/winit windows are DPI-aware.

param(
    [string]$OutDir = "E:\SmoothScrollTest\shots",
    [string]$Tag = "hello",
    [string]$ProcessName = "hello",
    [int]$ProcessId = 0,
    [switch]$FullOnly
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$PSStyle.OutputRendering = "PlainText"

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

if (-not ("SsCaptureWin" -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class SsCaptureWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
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

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$full = Join-Path $OutDir "$Tag-full.png"
$bmp.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
$fg = [SsCaptureWin]::ForegroundTitle()
"full=$full size=$($bounds.Width)x$($bounds.Height) foreground=[$fg]"

$proc = $null
if ($ProcessId -gt 0) {
    $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
} else {
    $proc = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
}

if ($proc) {
    $r = New-Object SsCaptureWin+RECT
    [void][SsCaptureWin]::GetWindowRect($proc.MainWindowHandle, [ref]$r)
    $w = $r.Right - $r.Left
    $h = $r.Bottom - $r.Top
    $ws = [math]::Round($proc.WorkingSet64 / 1MB, 1)
    $priv = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
    "proc pid=$($proc.Id) name=$($proc.ProcessName) hwnd=$($proc.MainWindowHandle) rect=$($r.Left),$($r.Top),$($r.Right),$($r.Bottom) wsMB=$ws privateMB=$priv title=[$($proc.MainWindowTitle)]"
    if (-not $FullOnly -and $w -gt 0 -and $h -gt 0) {
        $x = [Math]::Max(0, $r.Left)
        $y = [Math]::Max(0, $r.Top)
        $cw = [Math]::Min($w, $bounds.Width - $x)
        $ch = [Math]::Min($h, $bounds.Height - $y)
        if ($cw -gt 0 -and $ch -gt 0) {
            $rect = New-Object System.Drawing.Rectangle $x, $y, $cw, $ch
            $crop = $bmp.Clone($rect, $bmp.PixelFormat)
            $windowPath = Join-Path $OutDir "$Tag-window.png"
            $crop.Save($windowPath, [System.Drawing.Imaging.ImageFormat]::Png)
            $crop.Dispose()
            "window=$windowPath size=${cw}x${ch}"
        }
    }
} else {
    "proc=none (no running process with a main window: pid=$ProcessId name=$ProcessName)"
}

$g.Dispose()
$bmp.Dispose()
