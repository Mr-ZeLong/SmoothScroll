#!/usr/bin/env bash
# SmoothScroll — deploy a cross-built Windows exe from WSL onto the Windows desktop,
# launch it with a SCRATCH config dir, verify the UI window, capture screenshots,
# report working-set memory, and (by default) stop the runtime and its UI child.
#
# The tray runtime opens the settings window in a separate on-demand UI child
# process (same exe, different PID). This script detects the child's window,
# passes its PID to win-capture.ps1, and stops the runtime plus any same-exe
# child (the runtime's parent-PID watchdog closes the child after a hard kill).
#
# It NEVER touches E:\SmoothScroll (installed app), the production config dir or
# its HKCU Run entry: every run uses a scratch config dir under the deploy dir
# (--config-dir <scratch>, where the app disables autostart reconciliation) and
# forces start_with_os=false when seeding a config.
#
# Usage:
#   scripts/run-on-windows.sh <exe-wsl-path> [options] [-- <app args...>]
#
# Options:
#   --name <name>        process name / subfolder (default: exe basename without .exe)
#   --tag <tag>          screenshot file prefix (default: <name>)
#   --deploy-dir <win>   Windows scratch root (default: $SMOOTHSCROLL_WIN_DEPLOY_DIR or E:\SmoothScrollTest)
#   --out-dir <wsl>      WSL dir to copy screenshots into (default: <repo>/.research/env/screenshots)
#   --config-dir <win>   Scratch config dir (default: <deploy dir>\config)
#   --seed-config <wsl>  Copy this settings JSON into the scratch config dir before
#                        launch (start_with_os is forced to false)
#   --settle-ms <ms>     wait after the window appears before sampling/capturing (default 2500)
#   --keep               leave runtime + UI child running after capture (default: stop both)
#   --no-capture         skip the screenshot step
#   -h, --help
#
# Defaults added to the app arguments (unless already present in `-- <app args>`):
#   * `--config-dir <scratch>` (never the production config dir)
#   * `--show-settings` unless the args request `--minimized`, `--tray-panel`,
#     `--ui-only`, `--ui-child`, `--version`/`-V`, or already pass `--show-settings`
#
# Examples:
#   # real app with a fresh scratch config (onboarding opens): keep it running
#   scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe --keep
#   # seed a migrated config (autostart forced off) and open the Apps tab
#   scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe \
#       --seed-config .research/tmp/settings-doc.json -- --tab apps
#   # tray-only memory sample, no window wait/capture
#   scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe \
#       --no-capture -- --minimized
#
# Notes / caveats:
#   * A window launched from WSL/background may fail Windows' foreground lock and open
#     BEHIND the currently active app. Use `-- --topmost` (and `--no-auto-close` for the
#     tray panel) when the window must be visible for screenshots.
#   * /mnt/e is mounted read-only for Linux in the agent sandbox, so the exe/config are
#     copied by Windows PowerShell from \\wsl.localhost\<distro>\... and screenshots are
#     copied back from /mnt/e/... (readable).
#   * Never kill by process name: the installed app may be `smoothscroll-native.exe`.
#     This script only stops processes whose ExecutablePath equals the deployed scratch exe.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

usage() {
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"
}

if [ $# -lt 1 ] || [ "$1" = "-h" ] || [ "$1" = "--help" ]; then
  usage
  [ $# -lt 1 ] && exit 2 || exit 0
fi

EXE="$1"; shift
NAME=""
TAG=""
DEPLOY_BASE=""
OUT_DIR="$REPO_ROOT/.research/env/screenshots"
SETTLE_MS=2500
KEEP=0
CAPTURE=1
CONFIG_DIR=""
SEED_CONFIG=""
declare -a APP_ARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME="${2:?--name needs a value}"; shift 2 ;;
    --tag) TAG="${2:?--tag needs a value}"; shift 2 ;;
    --deploy-dir) DEPLOY_BASE="${2:?--deploy-dir needs a value}"; shift 2 ;;
    --out-dir) OUT_DIR="${2:?--out-dir needs a value}"; shift 2 ;;
    --config-dir) CONFIG_DIR="${2:?--config-dir needs a value}"; shift 2 ;;
    --seed-config) SEED_CONFIG="${2:?--seed-config needs a value}"; shift 2 ;;
    --settle-ms) SETTLE_MS="${2:?--settle-ms needs a value}"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    --no-capture) CAPTURE=0; shift ;;
    --) shift; APP_ARGS=("$@"); break ;;
    -h|--help) usage; exit 0 ;;
    *) echo "run-on-windows.sh: unknown option: $1" >&2; usage; exit 2 ;;
  esac
done

# Resolve exe path (absolute, relative to caller's cwd).
case "$EXE" in
  /*) : ;;
  *) EXE="$(pwd)/$EXE" ;;
esac
if [ ! -f "$EXE" ]; then
  echo "run-on-windows.sh: exe not found: $EXE" >&2
  exit 1
fi
if [ -n "$SEED_CONFIG" ] && [ ! -f "$SEED_CONFIG" ]; then
  echo "run-on-windows.sh: seed config not found: $SEED_CONFIG" >&2
  exit 1
fi
EXE_BASENAME="$(basename "$EXE")"
if [ -z "$NAME" ]; then NAME="${EXE_BASENAME%.exe}"; fi
if [ -z "$TAG" ]; then TAG="$NAME"; fi
if [ -z "$DEPLOY_BASE" ]; then
  DEPLOY_BASE="${SMOOTHSCROLL_WIN_DEPLOY_DIR:-E:\\SmoothScrollTest}"
fi
DEPLOY_BASE="${DEPLOY_BASE%\\}"
DEPLOY_DIR="${DEPLOY_BASE}\\${NAME}"
DEPLOY_EXE="${DEPLOY_DIR}\\${EXE_BASENAME}"
SHOTS_WIN="${DEPLOY_BASE}\\shots"
EXE_WIN="$(wslpath -w "$EXE")"
SHOTS_WSL="$(wslpath -u "$SHOTS_WIN")"
if [ -z "$CONFIG_DIR" ]; then CONFIG_DIR="${DEPLOY_DIR}\\config"; fi

# --- decide default app args (scratch config dir + ensure a window exists) -----------
has_flag() {
  local want="$1"; shift
  local a
  for a in "$@"; do
    if [ "$a" = "$want" ]; then return 0; fi
  done
  return 1
}
HAS_CONFIG_DIR=0
for a in ${APP_ARGS[@]+"${APP_ARGS[@]}"}; do
  case "$a" in --config-dir|--config-dir=*) HAS_CONFIG_DIR=1 ;; esac
done
if [ "$HAS_CONFIG_DIR" = "1" ] && [ -n "$SEED_CONFIG" ]; then
  echo "run-on-windows.sh: --seed-config needs the script-managed scratch config dir; remove --config-dir from app args or the script option" >&2
  exit 2
fi
HAS_SHOW=0; HAS_TRAY=0; NO_WINDOW=0
for a in ${APP_ARGS[@]+"${APP_ARGS[@]}"}; do
  case "$a" in
    --show-settings|--show-settings=*) HAS_SHOW=1 ;;
    --tray-panel) HAS_TRAY=1 ;;
    --minimized|--ui-only|--ui-child|--version|-V) NO_WINDOW=1 ;;
  esac
done
if [ "$HAS_SHOW" = "1" ] || [ "$HAS_TRAY" = "1" ]; then EXPECT_WINDOW=1; else
  if [ "$NO_WINDOW" = "1" ]; then EXPECT_WINDOW=0; else EXPECT_WINDOW=1; fi
fi
declare -a FINAL_ARGS=()
if [ "$HAS_CONFIG_DIR" = "0" ]; then
  FINAL_ARGS+=(--config-dir "$CONFIG_DIR")
fi
if [ "$EXPECT_WINDOW" = "1" ] && [ "$HAS_SHOW" = "0" ] && [ "$HAS_TRAY" = "0" ]; then
  FINAL_ARGS+=(--show-settings)
fi
FINAL_ARGS+=(${APP_ARGS[@]+"${APP_ARGS[@]}"})

SEED_WIN=""
if [ -n "$SEED_CONFIG" ]; then
  SEED_CONFIG_ABS="$(cd "$(dirname "$SEED_CONFIG")" && pwd)/$(basename "$SEED_CONFIG")"
  SEED_WIN="$(wslpath -w "$SEED_CONFIG_ABS")"
fi

TMP_DIR="$REPO_ROOT/.research/env/tmp"
mkdir -p "$TMP_DIR" "$OUT_DIR"
ARGS_JSON="$TMP_DIR/app-args-${NAME}-$$.json"
python3 -c 'import json,sys; print(json.dumps(sys.argv[1:]))' ${FINAL_ARGS[@]+"${FINAL_ARGS[@]}"} > "$ARGS_JSON"
ARGS_JSON_WIN="$(wslpath -w "$ARGS_JSON")"

# --- 1. deploy + launch + wait for main window + sample memory ------------------------
LAUNCH_PS="$TMP_DIR/launch-${NAME}-$$.ps1"
cat > "$LAUNCH_PS" <<'PSEOF'
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$PSStyle.OutputRendering = 'PlainText'
$deployExe = $env:SMOOTHSCROLL_DEPLOY_EXE
$src = $env:SMOOTHSCROLL_SRC
$cfgDir = $env:SMOOTHSCROLL_CFG
$seed = $env:SMOOTHSCROLL_SEED
$expectWindow = [int]$env:SMOOTHSCROLL_EXPECT_WINDOW
$settleMs = [int]$env:SMOOTHSCROLL_SETTLE_MS
$exeName = [System.IO.Path]::GetFileName($deployExe)
$argList = @()
$argsPath = $env:SMOOTHSCROLL_ARGS_JSON
if ($argsPath -and (Test-Path -LiteralPath $argsPath)) {
    $rawArgs = Get-Content -LiteralPath $argsPath -Raw
    if ($null -ne $rawArgs -and $rawArgs.Trim() -ne '') {
        $parsed = $rawArgs | ConvertFrom-Json
        if ($parsed -is [System.Array]) { $argList = @($parsed) }
        elseif ($null -ne $parsed) { $argList = @([string]$parsed) }
    }
}
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $deployExe) | Out-Null
Copy-Item -LiteralPath $src -Destination $deployExe -Force
"deployed=$deployExe bytes=$((Get-Item -LiteralPath $deployExe).Length)"
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
if ($seed -ne '') {
    $dst = Join-Path $cfgDir 'settings.json'
    Copy-Item -LiteralPath $seed -Destination $dst -Force
    $raw = Get-Content -LiteralPath $dst -Raw
    $fixed = $raw -replace '"start_with_os"\s*:\s*true', '"start_with_os": false'
    Set-Content -LiteralPath $dst -Value $fixed -Encoding utf8NoBOM -NoNewline
    "seeded_config=$dst start_with_os=false"
}
if ($argList.Count -gt 0) {
    $rt = Start-Process -FilePath $deployExe -ArgumentList $argList -PassThru
} else {
    $rt = Start-Process -FilePath $deployExe -PassThru
}
"PID=$($rt.Id)"
$win = $null
$rtProc = $null
$loopCount = 80
if ($expectWindow -eq 0) { $loopCount = 6 }
for ($i = 0; $i -lt $loopCount; $i++) {
    Start-Sleep -Milliseconds 250
    $rtProc = Get-Process -Id $rt.Id -ErrorAction SilentlyContinue
    if ($null -eq $rtProc) { break }
    if ($expectWindow -eq 1) {
        $peers = Get-CimInstance Win32_Process -Filter "Name='$exeName'" -ErrorAction SilentlyContinue |
            Where-Object { $_.ExecutablePath -ieq $deployExe }
        foreach ($p in @($peers)) {
            $gp = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue
            if ($gp -and $gp.MainWindowHandle -ne 0) { $win = $gp; break }
        }
        if ($win) { break }
    }
}
$winPid = 0; $winHwnd = 0; $winTitle = ''
if ($win) { $winPid = $win.Id; $winHwnd = $win.MainWindowHandle; $winTitle = $win.MainWindowTitle }
"UI_PID=$winPid"
"window_ready=$($winPid -ne 0) hwnd=$winHwnd title=[$winTitle]"
if ($null -eq $rtProc -and $null -eq $win) {
    "status=exited_early"
    exit 3
}
Start-Sleep -Milliseconds $settleMs
$samples = @()
for ($i = 0; $i -lt 3; $i++) {
    $p = Get-Process -Id $rt.Id -ErrorAction SilentlyContinue
    if ($null -eq $p) { break }
    $p.Refresh()
    $samples += ("{0}/{1}" -f [math]::Round($p.WorkingSet64/1MB,1), [math]::Round($p.PrivateMemorySize64/1MB,1))
    Start-Sleep -Milliseconds 1000
}
"mem_ws_private_MB=[$($samples -join ' ')]"
$uiSamples = @()
if ($winPid -ne 0) {
    for ($i = 0; $i -lt 2; $i++) {
        $p = Get-Process -Id $winPid -ErrorAction SilentlyContinue
        if ($null -eq $p) { break }
        $p.Refresh()
        $uiSamples += ("{0}/{1}" -f [math]::Round($p.WorkingSet64/1MB,1), [math]::Round($p.PrivateMemorySize64/1MB,1))
        Start-Sleep -Milliseconds 500
    }
}
"ui_mem_ws_private_MB=[$($uiSamples -join ' ')]"
PSEOF

echo "== deploy + launch =="
LAUNCH_OUT="$(env \
  SMOOTHSCROLL_DEPLOY_EXE="$DEPLOY_EXE" \
  SMOOTHSCROLL_SRC="$EXE_WIN" \
  SMOOTHSCROLL_CFG="$CONFIG_DIR" \
  SMOOTHSCROLL_SEED="$SEED_WIN" \
  SMOOTHSCROLL_EXPECT_WINDOW="$EXPECT_WINDOW" \
  SMOOTHSCROLL_SETTLE_MS="$SETTLE_MS" \
  SMOOTHSCROLL_ARGS_JSON="$ARGS_JSON_WIN" \
  pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$LAUNCH_PS")" 2>&1)"
LAUNCH_RC=$?
rm -f "$LAUNCH_PS" "$ARGS_JSON"
echo "$LAUNCH_OUT"
if [ $LAUNCH_RC -ne 0 ]; then
  echo "run-on-windows.sh: launch/wait failed (rc=$LAUNCH_RC)" >&2
  exit $LAUNCH_RC
fi
CHILD_PID="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^PID=\([0-9][0-9]*\).*/\1/p' | head -1)"
UI_PID="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^UI_PID=\([0-9][0-9]*\).*/\1/p' | head -1)"
[ -z "$UI_PID" ] && UI_PID=0
if [ -z "$CHILD_PID" ]; then
  echo "run-on-windows.sh: could not read PID from launch output" >&2
  exit 1
fi
echo "runtime_pid=$CHILD_PID ui_child_pid=$UI_PID config_dir=$CONFIG_DIR"

# --- 2. capture screenshots (full desktop + cropped window) ---------------------------
if [ "$CAPTURE" = "1" ]; then
  echo "== capture =="
  CAPTURE_PID="$CHILD_PID"
  if [ "$UI_PID" != "0" ]; then CAPTURE_PID="$UI_PID"; fi
  pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$SCRIPT_DIR/win-capture.ps1")" \
      -OutDir "$SHOTS_WIN" -Tag "$TAG" -ProcessId "$CAPTURE_PID" 2>&1
  CAP_RC=$?
  if [ $CAP_RC -ne 0 ]; then
    echo "run-on-windows.sh: capture failed (rc=$CAP_RC)" >&2
  else
    for f in "${TAG}-full.png" "${TAG}-window.png"; do
      if [ -f "$SHOTS_WSL/$f" ]; then
        cp -f "$SHOTS_WSL/$f" "$OUT_DIR/$f"
        echo "copied=$OUT_DIR/$f"
      fi
    done
  fi
fi

# --- 3. stop the runtime + its UI child (or keep both) --------------------------------
STOP_PS="$TMP_DIR/stop-${NAME}-$$.ps1"
cat > "$STOP_PS" <<'PSEOF'
$ErrorActionPreference = 'SilentlyContinue'
$exe = $env:SMOOTHSCROLL_DEPLOY_EXE
$rtPid = [int]$env:SMOOTHSCROLL_RT_PID
$keep = $env:SMOOTHSCROLL_KEEP -eq '1'
$exeName = [System.IO.Path]::GetFileName($exe)
function Get-DeployProcs {
    @(Get-CimInstance Win32_Process -Filter "Name='$exeName'" |
        Where-Object { $_.ExecutablePath -ieq $exe })
}
$pids = @(Get-DeployProcs | ForEach-Object { [int]$_.ProcessId })
if ($keep -eq '1') {
    "keeping_pids=$($pids -join ',') stop_both=Stop-Process -Id $($pids -join ',') -Force"
    return
}
# Stop the tray runtime first; its parent-PID watchdog closes the UI child within
# ~2 s. Any same-exe child still alive afterwards is stopped explicitly.
if ($rtPid -gt 0) { Stop-Process -Id $rtPid -Force -ErrorAction SilentlyContinue }
for ($i = 0; $i -lt 20; $i++) {
    Start-Sleep -Milliseconds 200
    if (@(Get-DeployProcs).Count -eq 0) { break }
}
$left = @(Get-DeployProcs)
if ($left.Count -gt 0) {
    $left | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 400
}
$after = @(Get-DeployProcs)
"stopped_pids=$($pids -join ',') remaining_pids=$($after | ForEach-Object { $_.ProcessId } -join ',')"
PSEOF
echo "== stop =="
STOP_OUT="$(env \
  SMOOTHSCROLL_DEPLOY_EXE="$DEPLOY_EXE" \
  SMOOTHSCROLL_RT_PID="$CHILD_PID" \
  SMOOTHSCROLL_KEEP="$KEEP" \
  pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$STOP_PS")" 2>&1)"
STOP_RC=$?
rm -f "$STOP_PS"
echo "${STOP_OUT:-stop failed (rc=$STOP_RC)}"

echo "== done =="
echo "deployed exe : $DEPLOY_EXE  (WSL: $EXE)"
echo "config dir   : $CONFIG_DIR (scratch; autostart reconciliation disabled)"
echo "screenshots  : $OUT_DIR/${TAG}-full.png, $OUT_DIR/${TAG}-window.png"
