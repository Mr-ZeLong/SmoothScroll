#!/usr/bin/env bash
# SmoothScroll — deploy a cross-built Windows exe from WSL onto the Windows desktop,
# launch it, verify the window, capture screenshots, report working-set memory, and
# (by default) stop it again.
#
# It NEVER touches E:\SmoothScroll (the installed SmoothScroll app) or its settings:
# everything goes under a scratch deploy dir (default E:\SmoothScrollTest\<name>\).
#
# Usage:
#   scripts/run-on-windows.sh <exe-wsl-path> [options] [-- <app args...>]
#
# Options:
#   --name <name>        process name / subfolder (default: exe basename without .exe)
#   --tag <tag>          screenshot file prefix (default: <name>)
#   --deploy-dir <win>   Windows scratch root (default: $SMOOTHSCROLL_WIN_DEPLOY_DIR or E:\SmoothScrollTest)
#   --out-dir <wsl>      WSL dir to copy screenshots into (default: <repo>/.research/env/screenshots)
#   --settle-ms <ms>     wait after the window appears before sampling/capturing (default 2500)
#   --keep               leave the process running after capture (default: stop that exact PID)
#   --no-capture         skip the screenshot step
#   -h, --help
#
# Examples:
#   # hello validation app (glow): auto-closes itself after 40 s as a safety net
#   scripts/run-on-windows.sh .research/env/hello/target/x86_64-pc-windows-gnu/release/hello.exe \
#       --tag hello-glow -- --topmost --auto-exit 40
#   # real app: keep it running after the screenshot
#   scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll.exe --keep
#
# Notes / caveats:
#   * A window launched from WSL/background may fail Windows' foreground lock and open
#     BEHIND the currently active app. Apps that accept `--topmost` (hello does) call
#     SetWindowPos(HWND_TOPMOST) to guarantee visibility for the screenshot. The repo's
#     real app should bring itself to the foreground on user activation (tray click /
#     second-instance activation) or call SetForegroundWindow/BringWindowToTop itself.
#   * /mnt/e is mounted read-only for Linux in the agent sandbox, so the exe is copied
#     by Windows PowerShell from \\wsl.localhost\<distro>\... and screenshots are copied
#     back from /mnt/e/... (readable).
#   * Never kill by process name for the real app: `smoothscroll-app` is the installed
#     Tauri build. This script only ever stops the exact PID it started.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

usage() {
  sed -n '2,40p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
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
declare -a APP_ARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME="${2:?--name needs a value}"; shift 2 ;;
    --tag) TAG="${2:?--tag needs a value}"; shift 2 ;;
    --deploy-dir) DEPLOY_BASE="${2:?--deploy-dir needs a value}"; shift 2 ;;
    --out-dir) OUT_DIR="${2:?--out-dir needs a value}"; shift 2 ;;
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

TMP_DIR="$REPO_ROOT/.research/env/tmp"
mkdir -p "$TMP_DIR" "$OUT_DIR"

# --- 1. deploy + launch + wait for main window + sample memory ------------------------
LAUNCH_PS="$TMP_DIR/launch-${NAME}-$$.ps1"
{
  cat <<EOF
\$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
\$OutputEncoding = [System.Text.Encoding]::UTF8
\$PSStyle.OutputRendering = "PlainText"
\$deployDir = '$DEPLOY_DIR'
\$deployExe = '$DEPLOY_EXE'
\$src = '$EXE_WIN'
New-Item -ItemType Directory -Force -Path \$deployDir | Out-Null
Copy-Item -LiteralPath \$src -Destination \$deployExe -Force
"deployed=\$deployExe bytes=\$((Get-Item -LiteralPath \$deployExe).Length)"
EOF
  printf '$argList = @('
  _first=1
  for a in "${APP_ARGS[@]}"; do
    if [ "$_first" = "1" ]; then _first=0; else printf ','; fi
    printf "'%s'" "$(printf '%s' "$a" | sed "s/'/''/g")"
  done
  printf ')\n'
  cat <<EOF
\$child = Start-Process -FilePath \$deployExe -ArgumentList \$argList -PassThru
"PID=\$(\$child.Id)"
\$proc = \$null
for (\$i = 0; \$i -lt 80; \$i++) {
    Start-Sleep -Milliseconds 250
    \$proc = Get-Process -Id \$child.Id -ErrorAction SilentlyContinue
    if (\$null -eq \$proc) { break }
    if (\$proc.MainWindowHandle -ne 0) { break }
}
if (\$null -eq \$proc) {
    "status=exited_early"
    exit 3
}
"window_ready=\$(\$proc.MainWindowHandle -ne 0) hwnd=\$(\$proc.MainWindowHandle) title=[\$(\$proc.MainWindowTitle)]"
Start-Sleep -Milliseconds $SETTLE_MS
\$samples = @()
for (\$i = 0; \$i -lt 3; \$i++) {
    \$proc = Get-Process -Id \$child.Id -ErrorAction SilentlyContinue
    if (\$null -eq \$proc) { break }
    \$proc.Refresh()
    \$samples += ("{0}/{1}" -f [math]::Round(\$proc.WorkingSet64/1MB,1), [math]::Round(\$proc.PrivateMemorySize64/1MB,1))
    Start-Sleep -Milliseconds 1000
}
"mem_ws_private_MB=[\$(\$samples -join ' ')]"
EOF
} > "$LAUNCH_PS"

echo "== deploy + launch =="
LAUNCH_OUT="$(pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$LAUNCH_PS")" 2>&1)"
LAUNCH_RC=$?
rm -f "$LAUNCH_PS"
echo "$LAUNCH_OUT"
if [ $LAUNCH_RC -ne 0 ]; then
  echo "run-on-windows.sh: launch/wait failed (rc=$LAUNCH_RC)" >&2
  exit $LAUNCH_RC
fi
CHILD_PID="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^PID=\([0-9][0-9]*\).*/\1/p' | head -1)"
if [ -z "$CHILD_PID" ]; then
  echo "run-on-windows.sh: could not read PID from launch output" >&2
  exit 1
fi

# --- 2. capture screenshots (full desktop + cropped window) ---------------------------
if [ "$CAPTURE" = "1" ]; then
  echo "== capture =="
  pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$SCRIPT_DIR/win-capture.ps1")" \
      -OutDir "$SHOTS_WIN" -Tag "$TAG" -ProcessId "$CHILD_PID" 2>&1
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

# --- 3. stop the exact PID we started (unless --keep) ---------------------------------
if [ "$KEEP" = "1" ]; then
  echo "keeping process pid=$CHILD_PID (stop later with: pwsh -NoProfile -Command 'Stop-Process -Id $CHILD_PID')"
else
  stop_ps="Stop-Process -Id $CHILD_PID -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 400; if (Get-Process -Id $CHILD_PID -ErrorAction SilentlyContinue) { 'still_running' } else { 'stopped' }"
  STATUS="$(pwsh -NoProfile -NonInteractive -Command "$stop_ps" 2>&1 | tr -d '\r' | tail -1)"
  echo "process pid=$CHILD_PID: ${STATUS:-unknown}"
fi

echo "== done =="
echo "deployed exe : $DEPLOY_EXE  (WSL: $EXE)"
echo "screenshots  : $OUT_DIR/${TAG}-full.png, ${TAG}-window.png"
