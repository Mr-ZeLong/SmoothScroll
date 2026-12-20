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
#   note=...                           (when -ProcessId had no window and a same-exe UI
#                                       child with a main window was used instead)
#
# `-ProcessId` may be the tray runtime (which has no window): the on-demand UI
# child runs the same executable and is selected as a fallback.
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
# crop rect and full-screen bitmap use different DPI spaces at 175% scaling.
[void][SsCaptureWin]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))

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
$requested = $null
if ($ProcessId -gt 0) {
    # The tray runtime has no main window: the on-demand UI child is a separate
    # process running the same executable. If the requested PID has no window,
    # fall back to a same-executable sibling that owns a visible main window.
    $requested = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if ($requested -and $requested.MainWindowHandle -ne 0) {
        $proc = $requested
    } else {
        $exe = $null
        try {
            $cim = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId" -ErrorAction SilentlyContinue
            if ($cim) { $exe = $cim.ExecutablePath }
        } catch {}
        if (-not $exe -and $requested) {
            try { $exe = $requested.Path } catch {}
        }
        $siblings = @()
        if ($exe) {
            $exeName = [System.IO.Path]::GetFileName($exe)
            $siblings = @(Get-CimInstance Win32_Process -Filter "Name='$exeName'" -ErrorAction SilentlyContinue |
                Where-Object { $_.ExecutablePath -ieq $exe -and [int]$_.ProcessId -ne $ProcessId } |
                ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue } |
                Where-Object { $_ -and $_.MainWindowHandle -ne 0 })
        }
        if ($siblings.Count -eq 0 -and $requested) {
            # Fallback if the image path could not be queried: same process name.
            $siblings = @(Get-Process -Name $requested.ProcessName -ErrorAction SilentlyContinue |
                Where-Object { $_.MainWindowHandle -ne 0 -and $_.Id -ne $ProcessId })
        }
        $proc = $siblings | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
        if ($proc) {
            "note=requested pid $ProcessId has no main window; using same-exe UI child pid $($proc.Id)"
        }
    }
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
