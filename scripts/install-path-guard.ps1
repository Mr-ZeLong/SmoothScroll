# SmoothScroll — Win32 physical-path guard for scripts/run-on-windows.sh.
#
# Dot-sourced by the generated launch script BEFORE any deploy/config write or
# process launch. The bash side already canonicalizes paths lexically
# (Win32 trailing dots/spaces, `..`, device paths, drive-relative paths); this
# guard is the Windows-side backstop: it resolves the real final path via
# GetFinalPathNameByHandleW (junctions/symlinks/8.3 short names) for the
# longest existing ancestor and re-checks installed-app / production-config /
# scratch-root containment before anything is copied or launched.
#
# PowerShell 5.1 and 7 compatible. No parameters: dot-source it and call
# Assert-SsInstallPaths (or the individual helpers from tests).
#
# Functions:
#   Get-SsRealPath <path>            real final path (existing ancestors resolved)
#   Test-SsPathUnder <base> <child>  strict containment (case-insensitive)
#   Test-SsPathSameOrUnder <b> <c>   same or contained
#   Test-SsIsRootPath <path>         drive root (C:\) or UNC share root (\\srv\share\)
#   Test-SsInstalledPath <path>      installed SmoothScroll app folder (E:\SmoothScrollRust)
#   Test-SsProdConfigPath <path>     production app-data tree (...\SmoothScroll\SmoothScroll)
#                                    including its config dir
#   Test-SsDeniedSystemPath <path>   Windows/ProgramData/ProgramFiles or sensitive user folders
#                                    (Documents/Desktop/.../AppData\Roaming, profile roots);
#                                    %TEMP% (AppData\Local\Temp) stays usable
#   Assert-SsInstallPaths -DeployBase <p> -DeployExe <p> -ConfigDir <p>
#                         [-AllowExternal] [-Seed <p>]
#                                    throws with a clear message when unsafe. Checks the
#                                    deploy base/exe as well as the config dir/seed against
#                                    the installed folder, the production app-data tree and
#                                    system/user directories; -AllowExternal only relaxes
#                                    the scratch-root containment, never those denials.

if (-not ("SsPathGuard" -as [type])) {
    Add-Type @"
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
public static class SsPathGuard {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(IntPtr h, StringBuilder buf, uint len, uint flags);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr h);
    private static readonly IntPtr InvalidHandle = new IntPtr(-1);

    // Resolve `path` to its real final path: walk up to the longest existing
    // ancestor, open it (FILE_FLAG_BACKUP_SEMANTICS for directories) and ask
    // GetFinalPathNameByHandleW, then append the normalized non-existing tail.
    // Works for drive and UNC paths; falls back to Path.GetFullPath on failure.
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

function Get-SsRealPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return '' }
    return [SsPathGuard]::RealPath($path)
}

function Test-SsPathUnder([string]$base, [string]$child) {
    if ([string]::IsNullOrWhiteSpace($base) -or [string]::IsNullOrWhiteSpace($child)) { return $false }
    $b = $base.TrimEnd('\')
    $c = $child.TrimEnd('\')
    if ($b.Length -eq 0 -or $c.Length -le $b.Length) { return $false }
    return $c.StartsWith($b + '\', [System.StringComparison]::OrdinalIgnoreCase)
}

function Test-SsPathSameOrUnder([string]$base, [string]$child) {
    if ([string]::IsNullOrWhiteSpace($base) -or [string]::IsNullOrWhiteSpace($child)) { return $false }
    $b = $base.TrimEnd('\')
    $c = $child.TrimEnd('\')
    if ($c -ieq $b) { return $true }
    return $c.StartsWith($b + '\', [System.StringComparison]::OrdinalIgnoreCase)
}

function Test-SsIsRootPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return $false }
    $p = $path.TrimEnd('\')
    if ($p -match '^[A-Za-z]:$') { return $true }
    if ($p -match '^\\\\[^\\]+\\[^\\]+$') { return $true }
    return $false
}

function Test-SsInstalledPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return $false }
    $p = $path.TrimEnd('\')
    foreach ($part in ($p -split '\\')) {
        if ($part -ieq 'smoothscrollrust') { return $true }
    }
    # Drive-root legacy `E:\SmoothScroll` layout (matches the bash-side rule).
    if ($p -match '^[A-Za-z]:\\SmoothScroll(\\|$)') { return $true }
    return $false
}

function Test-SsProdConfigPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return $false }
    $p = $path.TrimEnd('\')
    # The production app-data tree hosts config/, backups/ and uninstall backups;
    # deploy/config targets anywhere under it (including the config dir itself)
    # are refused.
    if ($p -match '\\SmoothScroll\\SmoothScroll(\\|$)') { return $true }
    if (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
        $prodData = Get-SsRealPath (Join-Path $env:APPDATA 'SmoothScroll\SmoothScroll')
        if (Test-SsPathSameOrUnder $prodData $p) { return $true }
        $prod = Get-SsRealPath (Join-Path $env:APPDATA 'SmoothScroll\SmoothScroll\config')
        if (Test-SsPathSameOrUnder $prod $p) { return $true }
    }
    return $false
}

# Windows/ProgramData/ProgramFiles trees plus sensitive user locations. The
# static patterns cover standard drive layouts even if the env vars are absent;
# the env-based trees cover redirected SystemRoot/ProgramData/ProgramFiles and
# the current user's profile. %TEMP% (AppData\Local\Temp) and other Local app
# paths remain usable as scratch.
function Test-SsDeniedSystemPath([string]$path) {
    if ([string]::IsNullOrWhiteSpace($path)) { return $false }
    $p = $path.TrimEnd('\')
    $trees = @()
    foreach ($varName in @('SystemRoot', 'windir', 'ProgramData', 'ProgramFiles', 'ProgramFiles(x86)')) {
        $val = [Environment]::GetEnvironmentVariable($varName)
        if (-not [string]::IsNullOrWhiteSpace($val)) {
            try { $trees += ([System.IO.Path]::GetFullPath($val)).TrimEnd('\') } catch { }
        }
    }
    foreach ($t in $trees) {
        if ($p -ieq $t -or $p.StartsWith($t + '\', [System.StringComparison]::OrdinalIgnoreCase)) { return $true }
    }
    if ($p -match '^[A-Za-z]:\\Users(\\[^\\]+)?$') { return $true }
    if ($p -match '^[A-Za-z]:\\Users\\(Public|Default|Default User|All Users)(\\|$)') { return $true }
    if ($p -match '^[A-Za-z]:\\Users\\[^\\]+\\(Documents|Desktop|Downloads|Pictures|Music|Videos|OneDrive|AppData\\Roaming)(\\|$)') { return $true }
    if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        $prof = ''
        try { $prof = ([System.IO.Path]::GetFullPath($env:USERPROFILE)).TrimEnd('\') } catch { $prof = '' }
        if ($prof -ne '') {
            if ($p -ieq $prof) { return $true }
            $parent = Split-Path -Parent $prof
            if ($parent -and ($p -ieq $parent)) { return $true }
        }
    }
    return $false
}

function Assert-SsInstallPaths {
    param(
        [Parameter(Mandatory = $true)][string]$DeployBase,
        [Parameter(Mandatory = $true)][string]$DeployExe,
        [Parameter(Mandatory = $true)][string]$ConfigDir,
        [switch]$AllowExternal,
        [string]$Seed = ''
    )
    if ([string]::IsNullOrWhiteSpace($DeployBase) -or [string]::IsNullOrWhiteSpace($DeployExe) -or [string]::IsNullOrWhiteSpace($ConfigDir)) {
        throw "path guard: missing required path (deployBase/deployExe/configDir)"
    }
    $realBase = Get-SsRealPath $DeployBase
    $realExe = Get-SsRealPath $DeployExe
    $realCfg = Get-SsRealPath $ConfigDir
    foreach ($check in @(@('deploy base', $realBase), @('deploy exe', $realExe), @('config dir', $realCfg))) {
        $label = $check[0]
        $p = $check[1]
        if (Test-SsIsRootPath $p) {
            throw "path guard: $label resolves to a drive/share root '$p'; refusing"
        }
        if (Test-SsInstalledPath $p) {
            throw "path guard: $label resolves into the installed SmoothScroll app folder '$p'; refusing"
        }
        if ($label -eq 'config dir') {
            # Keep the historical "production config directory" wording for the
            # config dir (docs/tests match it); the match now also covers the
            # surrounding production app-data tree.
            if (Test-SsProdConfigPath $p) {
                throw "path guard: config dir resolves to the production config directory '$p'; refusing"
            }
        } elseif (Test-SsProdConfigPath $p) {
            throw "path guard: $label resolves into the production data/config directory '$p'; refusing"
        }
        if (Test-SsDeniedSystemPath $p) {
            throw "path guard: $label resolves into a system/user directory '$p'; refusing"
        }
    }
    if (-not (Test-SsPathUnder $realBase $realExe)) {
        throw "path guard: deploy exe '$realExe' is not strictly inside the deploy base '$realBase'; refusing"
    }
    if (Test-SsProdConfigPath $realCfg) {
        throw "path guard: config dir resolves to the production config directory '$realCfg'; refusing"
    }
    if ($realCfg -ieq $realBase) {
        throw "path guard: config dir resolves to the deploy base '$realCfg'; refusing"
    }
    if (-not $AllowExternal) {
        if (-not (Test-SsPathUnder $realBase $realCfg)) {
            throw "path guard: config dir '$realCfg' is outside the scratch deploy base '$realBase' (use --allow-external-config-dir to override)"
        }
    }
    if ($Seed -ne '') {
        $realSeed = Get-SsRealPath $Seed
        if (Test-SsIsRootPath $realSeed) {
            throw "path guard: seed config resolves to a drive/share root '$realSeed'; refusing"
        }
        if (Test-SsInstalledPath $realSeed) {
            throw "path guard: seed config resolves into the installed SmoothScroll app folder '$realSeed'; refusing"
        }
        if (Test-SsProdConfigPath $realSeed) {
            throw "path guard: seed config resolves inside the production config directory '$realSeed'; refusing"
        }
        if (Test-SsDeniedSystemPath $realSeed) {
            throw "path guard: seed config resolves into a system/user directory '$realSeed'; refusing"
        }
    }
}
