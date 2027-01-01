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
# It NEVER touches E:\SmoothScrollRust (installed app), the production app-data
# tree (\SmoothScroll\SmoothScroll: config/backups), or its HKCU Run entry: every
# run uses a scratch config dir under the deploy dir (--config-dir <scratch>,
# where the app disables autostart reconciliation) and forces start_with_os=false
# when seeding a config. Deploy/config targets under the installed folder, the
# production app-data tree, Windows/ProgramData/ProgramFiles or sensitive user
# folders (Documents/Desktop/.../AppData\Roaming, profile roots) are refused on
# both the bash side and the Windows path guard; --allow-external-config-dir
# only relaxes the scratch-root containment, never those denials.
#
# Usage:
#   scripts/run-on-windows.sh <exe-wsl-path> [options] [-- <app args...>]
#
# Options:
#   --name <name>        process name / subfolder (default: exe basename without .exe)
#   --tag <tag>          screenshot file prefix (default: <name>)
#   --deploy-dir <win>   Windows scratch root (default: $SMOOTHSCROLL_WIN_DEPLOY_DIR or
#                        E:\SmoothScrollTest — machine-specific default; override on other
#                        machines or the launch step fails with a clear drive message)
#   --out-dir <wsl>      WSL dir to copy screenshots into (default: <repo>/.research/env/screenshots)
#   --config-dir <win>   Scratch config dir (default: <deploy base>\<name>\config)
#   --seed-config <wsl>  Copy this settings JSON into the scratch config dir before
#                        launch (start_with_os is forced to false)
#   --allow-external-config-dir  Allow --config-dir (script option or app arg) outside
#                        the scratch deploy root (still refused for the production config dir)
#   --settle-ms <ms>     wait after the window appears before sampling/capturing (default 2500)
#   --keep               leave runtime + UI child running after capture (default: stop both)
#   --no-capture         skip the screenshot step
#   -h, --help
#
# Defaults added to the app arguments (unless already present in `-- <app args>`):
#   * `--config-dir <scratch>` (never the production config dir)
#   * `--show-settings` unless the args request `--minimized`, `--tray-panel`,
#     `--ui-only`, `--ui-child`, `--version`/`-V`, `--help`/`-h`, or already pass
#     `--show-settings`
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
#     This script only stops processes whose ExecutablePath equals the deployed scratch exe;
#     the runtime PID parsed from the launch step is re-verified against that exact path
#     before it is stopped.
#   * `--name` and `--tag` must be single safe path components ([A-Za-z0-9._-], not . or ..)
#     and `--tag` must not start with '-'; `--settle-ms` must be a non-negative integer.
#     `--out-dir` is canonicalized and checked against the installed/production/system/user
#     path denials too. Invalid values exit 2 before any action.
#   * Windows paths are canonicalized before validation: Win32 strips trailing dots/spaces
#     from path components, so `E:\SmoothScrollRust.` -> `E:\SmoothScrollRust`,
#     `...\config.` -> `...\config`; `..`, device paths (`\\?\...`), drive-relative paths
#     and drive/UNC roots are rejected/normalized so they cannot bypass the installed-app
#     or production-config guards. The deploy base/dir/exe, config dir and seed are also
#     refused under the production app-data tree (\SmoothScroll\SmoothScroll, including
#     config/) and under Windows/ProgramData/ProgramFiles or sensitive user folders
#     (Documents/Desktop/Downloads/.../AppData\Roaming, profile roots; %TEMP% stays usable).
#     A Windows-side realpath guard (install-path-guard.ps1) re-checks
#     junctions/symlinks/8.3 aliases and the same denials before the launch copies anything.
#     App-args `--config-dir` is held to the scratch-root rule too (unless
#     `--allow-external-config-dir`) and is rewritten to its canonical form.
#   * Exit status: 0 only when every requested step succeeded. A missing expected window,
#     capture failure, missing fresh screenshot, copy failure, stop failure or leftover
#     runtime/UI PID makes the script exit non-zero (after attempting cleanup).
#   * Query runs (`-- --version`/`-V`/`--help`/`-h`): the app prints and exits before any
#     window; the launch step captures its stdout/stderr, returns the app's exit code and
#     the script skips capture/stop and exits 0 on a successful query.
#   * `--keep` leaves the runtime/UI child running by design; a missing window or capture
#     failure still exits non-zero.
#   * PowerShell process queries escape single quotes in the executable name for WQL (WQL
#     requires `\'`, not SQL-style `''`); paths are then compared with -ieq in PowerShell.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

# This script relies on python3 (path helpers / JSON config), wslpath (WSL <-> Windows
# paths) and pwsh (launch/capture/stop). It runs without `set -e`, so check the tools
# explicitly: missing ones fail with a clear message instead of silently dropping
# arguments or launching a half-configured app. (`--help` does not need them.)
require_pwsh() {
  if ! command -v pwsh >/dev/null 2>&1; then
    echo "run-on-windows.sh: 'pwsh' (PowerShell 7) not found on PATH; install PowerShell 7 or add it to PATH" >&2
    exit 1
  fi
}

# Windows path helpers. User-supplied paths are canonicalized with Win32
# component rules (strip trailing dots/spaces, resolve `.`/`..`, reject device
# paths / drive-relative spellings / reserved device names) before any guard
# compares them. This closes the `E:\SmoothScrollRust.` / `...\config.` alias
# bypass; the Windows-side launch preflight (install-path-guard.ps1) then
# resolves real final paths (junctions/symlinks/8.3 names) before writing.
win_canon() { # <label> <path>: prints canonical path, or error+exit 1
  python3 - "$1" "$2" <<'PY'
import ntpath, re, sys
label, raw = sys.argv[1], sys.argv[2]
def fail(msg):
    print(f"run-on-windows.sh: {label}: {msg}", file=sys.stderr)
    sys.exit(1)
p = raw.strip()
if not p:
    fail("empty path")
if p.startswith(("\\\\?\\", "\\\\.\\", "//?/", "//./")):
    fail(f"Windows device/verbatim paths are not supported (got {raw!r})")
p = p.replace("/", "\\")
drive, rest = ntpath.splitdrive(p)
if not drive:
    fail(f"must be an absolute Windows path with a drive or UNC share (got {raw!r})")
if re.fullmatch(r"[A-Za-z]:", drive):
    if not rest.startswith("\\"):
        fail(f"drive-relative paths are not allowed (got {raw!r})")
    prefix = drive[0].upper() + ":"
else:
    if not drive.startswith("\\\\") or len(drive.split("\\")) != 4:
        fail(f"invalid UNC share path (got {raw!r})")
    prefix = drive
reserved = {
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
}
stack = []
for part in rest.split("\\"):
    if part in ("", "."):
        continue
    if part == "..":
        if stack:
            stack.pop()
        continue
    clean = part.rstrip(" .")  # Win32 strips trailing dots/spaces on components
    if not clean:
        continue
    if clean != part:
        print(f"run-on-windows.sh: warning: {label}: normalized Win32 alias component {part!r} -> {clean!r}", file=sys.stderr)
    if re.search(r'[<>:"|?*]', clean):
        fail(f"invalid character in path component {part!r}")
    if clean.upper() in reserved:
        fail(f"reserved Windows device name in path component {part!r}")
    stack.append(clean)
print(prefix + "\\" + "\\".join(stack) if stack else prefix + "\\")
PY
}
win_lower() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}
win_strictly_under() { # <canonical base> <canonical child>
  python3 -c 'import sys
b=sys.argv[1].rstrip("\\").lower(); c=sys.argv[2].rstrip("\\").lower()
sys.exit(0 if len(c) > len(b) and c.startswith(b + "\\") else 1)' "$1" "$2"
}
win_is_root() { # drive root (E:\) or UNC share root (\\server\share\)
  local p="${1%\\}"
  [[ "$p" =~ ^[A-Za-z]:$ ]] && return 0
  [[ "$p" =~ ^\\\\[^\\]+\\[^\\]+$ ]] && return 0
  return 1
}
win_is_installed_path() { # installed app folder heuristics on a canonical path
  case "$(win_lower "${1%\\}")" in
    *\\smoothscrollrust|*\\smoothscrollrust\\*) return 0 ;;
    [a-z]:\\smoothscroll|[a-z]:\\smoothscroll\\*) return 0 ;;
  esac
  return 1
}
is_prod_config_path() { # canonical path: production app-data tree (config/backups, incl. config itself)
  case "$(win_lower "${1%\\}")" in
    *\\smoothscroll\\smoothscroll|*\\smoothscroll\\smoothscroll\\*) return 0 ;;
  esac
  return 1
}
is_denied_system_or_user_path() { # canonical path: Windows/ProgramData/ProgramFiles trees + sensitive user folders
  local p
  p="$(win_lower "${1%\\}")"
  local re_sys='^[a-z]:\\(windows|programdata|program files|program files \\(x86\\))(\\|$)'
  local re_user_root='^[a-z]:\\users(\\[^\\]+)?$'
  local re_user_pub='^[a-z]:\\users\\(public|default|default user|all users)(\\|$)'
  local re_user_sens='^[a-z]:\\users\\[^\\]+\\(documents|desktop|downloads|pictures|music|videos|onedrive|appdata\\roaming)(\\|$)'
  [[ "$p" =~ $re_sys ]] && return 0
  [[ "$p" =~ $re_user_root ]] && return 0
  [[ "$p" =~ $re_user_pub ]] && return 0
  [[ "$p" =~ $re_user_sens ]] && return 0
  return 1
}

# Canonicalize --out-dir (WSL path) and hold it to the same installed / production
# config / system+user directory denials as deploy/config paths. The Windows-side
# spelling comes from wslpath -w, so /mnt/c/... and symlinked Windows trees map to
# their real Windows path before the checks.
validate_out_dir() { # <wsl path>; prints canonical WSL path or exits 2
  local raw="$1" abs win
  case "$raw" in
    /*) abs="$raw" ;;
    *) abs="$(pwd)/$raw" ;;
  esac
  if command -v realpath >/dev/null 2>&1; then
    abs="$(realpath -m -- "$abs" 2>/dev/null || printf '%s' "$abs")"
  fi
  if [ "$abs" = "/" ]; then
    echo "run-on-windows.sh: refusing --out-dir '$raw': filesystem root is not a screenshot target" >&2
    exit 2
  fi
  win="$(wslpath -w "$abs" 2>/dev/null || true)"
  if [ -z "$win" ]; then
    echo "run-on-windows.sh: --out-dir '$raw' could not be mapped to a Windows path for validation; refusing" >&2
    exit 2
  fi
  win="$(win_canon "--out-dir" "$win")" || exit 2
  if win_is_root "$win"; then
    echo "run-on-windows.sh: refusing --out-dir at a drive/UNC share root ('$win')" >&2
    exit 2
  fi
  if win_is_installed_path "$win"; then
    echo "run-on-windows.sh: refusing --out-dir inside the installed app folder ('$win')" >&2
    exit 2
  fi
  if is_prod_config_path "$win"; then
    echo "run-on-windows.sh: refusing --out-dir in the production app-data/config directory ('$win')" >&2
    exit 2
  fi
  if is_denied_system_or_user_path "$win"; then
    echo "run-on-windows.sh: refusing --out-dir in a system/user directory ('$win')" >&2
    exit 2
  fi
  printf '%s' "$abs"
}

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
ALLOW_EXTERNAL_CONFIG=0
FULL_ONLY=0
declare -a APP_ARGS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME="${2:?--name needs a value}"; shift 2 ;;
    --tag) TAG="${2:?--tag needs a value}"; shift 2 ;;
    --deploy-dir) DEPLOY_BASE="${2:?--deploy-dir needs a value}"; shift 2 ;;
    --out-dir) OUT_DIR="${2:?--out-dir needs a value}"; shift 2 ;;
    --config-dir) CONFIG_DIR="${2:?--config-dir needs a value}"; shift 2 ;;
    --seed-config) SEED_CONFIG="${2:?--seed-config needs a value}"; shift 2 ;;
    --allow-external-config-dir) ALLOW_EXTERNAL_CONFIG=1; shift ;;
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
for tool in python3 wslpath; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "run-on-windows.sh: required tool not found on PATH: $tool" >&2
    exit 1
  fi
done
EXE_BASENAME="$(basename "$EXE")"
if [ -z "$NAME" ]; then NAME="${EXE_BASENAME%.exe}"; fi
if [ -z "$TAG" ]; then TAG="$NAME"; fi
# `--name` selects a deploy subfolder and `--tag` a screenshot filename prefix:
# both must be safe single path components (no separators, no `.`/`..`).
# `--name` additionally must not end in `.` (Win32 strips it) or be a reserved
# device name / the installed-app folder name.
for pair in "name:$NAME" "tag:$TAG"; do
  kind="${pair%%:*}"; val="${pair#*:}"
  if ! [[ "$val" =~ ^[A-Za-z0-9._-]+$ ]] || [ "$val" = "." ] || [ "$val" = ".." ]; then
    echo "run-on-windows.sh: --$kind must be a safe single path component ([A-Za-z0-9._-], not . or ..): '$val'" >&2
    exit 2
  fi
  if [ "$kind" = "tag" ] && [[ "$val" == -* ]]; then
    echo "run-on-windows.sh: --tag must not start with '-' (it is passed as a PowerShell argument value): '$val'" >&2
    exit 2
  fi
  if [ "$kind" = "name" ]; then
    case "$(win_lower "$val")" in
      *.)
        echo "run-on-windows.sh: --name must not end with '.' (Win32 strips trailing dots; pick a plain folder name): '$val'" >&2
        exit 2 ;;
      con|prn|aux|nul|com[1-9]|lpt[1-9]|con.*|prn.*|aux.*|nul.*|com[1-9].*|lpt[1-9].*)
        echo "run-on-windows.sh: --name must not be a reserved Windows device name: '$val'" >&2
        exit 2 ;;
      smoothscrollrust|smoothscroll)
        echo "run-on-windows.sh: refusing to deploy into the installed app folder; choose another --name: '$val'" >&2
        exit 2 ;;
    esac
  fi
done
case "$SETTLE_MS" in
  ''|*[!0-9]*)
    echo "run-on-windows.sh: --settle-ms must be a non-negative integer (got '$SETTLE_MS')" >&2
    exit 2 ;;
esac
OUT_DIR="$(validate_out_dir "$OUT_DIR")" || exit 2
if [ -z "$OUT_DIR" ]; then
  echo "run-on-windows.sh: invalid --out-dir" >&2
  exit 2
fi
if [ -z "$DEPLOY_BASE" ]; then
  DEPLOY_BASE="${SMOOTHSCROLL_WIN_DEPLOY_DIR:-E:\\SmoothScrollTest}"
fi
DEPLOY_BASE="$(win_canon "--deploy-dir" "$DEPLOY_BASE")" || exit 2
if win_is_root "$DEPLOY_BASE"; then
  echo "run-on-windows.sh: --deploy-dir must not be a drive/UNC share root (got '$DEPLOY_BASE'); pass a scratch folder" >&2
  exit 2
fi
if win_is_installed_path "$DEPLOY_BASE"; then
  echo "run-on-windows.sh: refusing to deploy into the installed app folder '$DEPLOY_BASE'; choose a scratch --deploy-dir/--name" >&2
  exit 2
fi
if is_prod_config_path "$DEPLOY_BASE"; then
  echo "run-on-windows.sh: refusing to deploy into the production app-data/config directory '$DEPLOY_BASE'; choose a scratch --deploy-dir" >&2
  exit 2
fi
if is_denied_system_or_user_path "$DEPLOY_BASE"; then
  echo "run-on-windows.sh: refusing to deploy into a system/user directory '$DEPLOY_BASE'; choose a scratch --deploy-dir" >&2
  exit 2
fi
DEPLOY_DIR="$(win_canon "--deploy-dir/--name" "${DEPLOY_BASE}\\${NAME}")" || exit 2
DEPLOY_EXE="$(win_canon "--deploy-dir/--name" "${DEPLOY_DIR}\\${EXE_BASENAME}")" || exit 2
SHOTS_WIN="$(win_canon "--deploy-dir shots" "${DEPLOY_BASE}\\shots")" || exit 2
if ! win_strictly_under "$DEPLOY_BASE" "$DEPLOY_DIR" || ! win_strictly_under "$DEPLOY_BASE" "$DEPLOY_EXE"; then
  echo "run-on-windows.sh: resolved deploy dir is not strictly under the scratch root '$DEPLOY_BASE' (got '$DEPLOY_DIR')" >&2
  exit 2
fi
if win_is_installed_path "$DEPLOY_DIR" || win_is_installed_path "$DEPLOY_EXE"; then
  echo "run-on-windows.sh: refusing to deploy into the installed app folder '$DEPLOY_DIR'; choose a scratch --deploy-dir/--name" >&2
  exit 2
fi
if is_prod_config_path "$DEPLOY_DIR" || is_prod_config_path "$DEPLOY_EXE"; then
  echo "run-on-windows.sh: refusing to deploy into the production app-data/config directory '$DEPLOY_DIR'; choose a scratch --deploy-dir/--name" >&2
  exit 2
fi
if is_denied_system_or_user_path "$DEPLOY_DIR" || is_denied_system_or_user_path "$DEPLOY_EXE"; then
  echo "run-on-windows.sh: refusing to deploy into a system/user directory '$DEPLOY_DIR'; choose a scratch --deploy-dir/--name" >&2
  exit 2
fi
EXE_WIN="$(wslpath -w "$EXE")"
if [ -z "$EXE_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map the exe path '$EXE'" >&2
  exit 1
fi
SHOTS_WSL="$(wslpath -u "$SHOTS_WIN")"
if [ -z "$SHOTS_WSL" ]; then
  echo "run-on-windows.sh: warning: wslpath -u could not map '$SHOTS_WIN'; screenshots will stay on Windows" >&2
fi
if [ -z "$CONFIG_DIR" ]; then CONFIG_DIR="${DEPLOY_DIR}\\config"; fi
CONFIG_DIR="$(win_canon "--config-dir" "$CONFIG_DIR")" || exit 2
if win_is_root "$CONFIG_DIR"; then
  echo "run-on-windows.sh: --config-dir must not be a drive/UNC share root (got '$CONFIG_DIR')" >&2
  exit 2
fi
if win_is_installed_path "$CONFIG_DIR"; then
  echo "run-on-windows.sh: refusing a --config-dir inside the installed app folder: '$CONFIG_DIR'" >&2
  exit 2
fi
if is_prod_config_path "$CONFIG_DIR"; then
  echo "run-on-windows.sh: refusing to use the production config dir '$CONFIG_DIR'; pass a scratch --config-dir" >&2
  exit 2
fi
if is_denied_system_or_user_path "$CONFIG_DIR"; then
  echo "run-on-windows.sh: refusing a --config-dir in a system/user directory: '$CONFIG_DIR'" >&2
  exit 2
fi
if ! win_strictly_under "$DEPLOY_BASE" "$CONFIG_DIR"; then
  if [ "$ALLOW_EXTERNAL_CONFIG" != "1" ]; then
    echo "run-on-windows.sh: --config-dir must be inside the scratch root '$DEPLOY_BASE' (use --allow-external-config-dir to override): '$CONFIG_DIR'" >&2
    exit 2
  fi
  if [ -n "$SEED_CONFIG" ]; then
    echo "run-on-windows.sh: --seed-config requires the scratch config dir inside '$DEPLOY_BASE'; '$CONFIG_DIR' is outside" >&2
    exit 2
  fi
fi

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
# Validate one app-args `--config-dir` value: canonicalize (Win32 aliases), then
# apply the same installed/production/scratch-root rules as the script option.
# Prints the canonical path; errors exit the substitution with status 2.
validate_app_config_dir() { # <label> <value>
  local canon
  canon="$(win_canon "$1" "$2")" || exit 2
  if win_is_root "$canon"; then
    echo "run-on-windows.sh: $1 must not be a drive/UNC share root (got '$canon')" >&2
    exit 2
  fi
  if win_is_installed_path "$canon"; then
    echo "run-on-windows.sh: refusing $1 inside the installed app folder: '$canon'" >&2
    exit 2
  fi
  if is_prod_config_path "$canon"; then
    echo "run-on-windows.sh: refusing the production config dir in app args: '$canon'" >&2
    exit 2
  fi
  if is_denied_system_or_user_path "$canon"; then
    echo "run-on-windows.sh: refusing $1 in a system/user directory: '$canon'" >&2
    exit 2
  fi
  if ! win_strictly_under "$DEPLOY_BASE" "$canon"; then
    if [ "$ALLOW_EXTERNAL_CONFIG" != "1" ]; then
      echo "run-on-windows.sh: app-args --config-dir must be inside the scratch root '$DEPLOY_BASE' (use --allow-external-config-dir to override): '$canon'" >&2
      exit 2
    fi
  fi
  printf '%s' "$canon"
}
# The app-args `--config-dir` bypasses the script option: canonicalize it,
# reject the production config dir/installed folder/roots, apply the
# scratch-root rule and rewrite the app argument to the canonical path.
idx=0
while [ "$idx" -lt "${#APP_ARGS[@]}" ]; do
  arg="${APP_ARGS[$idx]}"
  case "$arg" in
    --config-dir)
      val="${APP_ARGS[$((idx + 1))]:-}"
      if [ -z "$val" ] || [[ "$val" == --* ]]; then
        echo "run-on-windows.sh: --config-dir in app args needs a non-empty value (got '${val:-<missing>}')" >&2
        exit 2
      fi
      canon="$(validate_app_config_dir '--config-dir in app args' "$val")" || exit 2
      APP_ARGS[$((idx + 1))]="$canon"
      idx=$((idx + 2)) ;;
    --config-dir=*)
      val="${arg#--config-dir=}"
      if [ -z "$val" ]; then
        echo "run-on-windows.sh: --config-dir= in app args needs a non-empty value" >&2
        exit 2
      fi
      canon="$(validate_app_config_dir '--config-dir in app args' "$val")" || exit 2
      APP_ARGS[$idx]="--config-dir=$canon"
      idx=$((idx + 1)) ;;
    *) idx=$((idx + 1)) ;;
  esac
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
    --minimized|--ui-only|--ui-child|--version|-V|--help|-h) NO_WINDOW=1 ;;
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
  if [ -z "$SEED_WIN" ]; then
    echo "run-on-windows.sh: wslpath -w could not map the seed config '$SEED_CONFIG_ABS'" >&2
    exit 1
  fi
  SEED_WIN="$(win_canon "--seed-config" "$SEED_WIN")" || exit 2
  if win_is_installed_path "$SEED_WIN"; then
    echo "run-on-windows.sh: refusing a --seed-config inside the installed app folder: '$SEED_WIN'" >&2
    exit 2
  fi
  if is_prod_config_path "$SEED_WIN"; then
    echo "run-on-windows.sh: refusing a --seed-config inside the production config dir: '$SEED_WIN'" >&2
    exit 2
  fi
  if is_denied_system_or_user_path "$SEED_WIN"; then
    echo "run-on-windows.sh: refusing a --seed-config in a system/user directory: '$SEED_WIN'" >&2
    exit 2
  fi
fi

TMP_DIR="$REPO_ROOT/.research/env/tmp"
mkdir -p "$TMP_DIR" "$OUT_DIR" || { echo "run-on-windows.sh: could not create '$TMP_DIR' or '$OUT_DIR'" >&2; exit 1; }
ARGS_JSON="$TMP_DIR/app-args-${NAME}-$$.json"
if ! python3 -c 'import json,sys; print(json.dumps(sys.argv[1:]))' ${FINAL_ARGS[@]+"${FINAL_ARGS[@]}"} > "$ARGS_JSON" || [ ! -s "$ARGS_JSON" ]; then
  echo "run-on-windows.sh: could not write app arguments JSON '$ARGS_JSON'" >&2
  exit 1
fi
ARGS_JSON_WIN="$(wslpath -w "$ARGS_JSON")"
if [ -z "$ARGS_JSON_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map '$ARGS_JSON'" >&2
  exit 1
fi
# Passing structured data via a JSON file path (not env vars) is required:
# WSL does not forward arbitrary Linux env vars to Windows processes.
GUARD_PS="$SCRIPT_DIR/install-path-guard.ps1"
if [ ! -f "$GUARD_PS" ]; then
  echo "run-on-windows.sh: missing Windows path guard '$GUARD_PS'" >&2
  exit 1
fi
GUARD_PS_WIN="$(wslpath -w "$GUARD_PS")"
if [ -z "$GUARD_PS_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map the path guard '$GUARD_PS'" >&2
  exit 1
fi
LAUNCH_CFG="$TMP_DIR/launch-cfg-${NAME}-$$.json"
python3 - "$LAUNCH_CFG" "$DEPLOY_EXE" "$EXE_WIN" "$CONFIG_DIR" "$SEED_WIN" "$EXPECT_WINDOW" "$SETTLE_MS" "$ARGS_JSON_WIN" "$DEPLOY_BASE" "$ALLOW_EXTERNAL_CONFIG" "$GUARD_PS_WIN" <<'PY'
import json, sys
out, deploy, src, cfg, seed, expect, settle, args, base, allow, guard = sys.argv[1:12]
with open(out, "w", encoding="utf-8") as f:
    json.dump({"deployExe": deploy, "src": src, "cfgDir": cfg, "seed": seed,
               "expectWindow": int(expect), "settleMs": int(settle), "argsPath": args,
               "deployBase": base, "allowExternal": int(allow), "guardPath": guard}, f)
PY
if [ $? -ne 0 ] || [ ! -s "$LAUNCH_CFG" ]; then
  echo "run-on-windows.sh: could not write launch config '$LAUNCH_CFG'" >&2
  exit 1
fi
LAUNCH_CFG_WIN="$(wslpath -w "$LAUNCH_CFG")"
if [ -z "$LAUNCH_CFG_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map '$LAUNCH_CFG'" >&2
  exit 1
fi

# --- 1. deploy + launch + wait for main window + sample memory ------------------------
LAUNCH_PS="$TMP_DIR/launch-${NAME}-$$.ps1"
cat > "$LAUNCH_PS" <<'PSEOF'
param([string]$ConfigPath)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
if ($null -ne (Get-Variable -Name PSStyle -ErrorAction SilentlyContinue)) {
    $PSStyle.OutputRendering = 'PlainText'
}
$lc = Get-Content -LiteralPath $ConfigPath -Raw | ConvertFrom-Json
$deployExe = [string]$lc.deployExe
$src = [string]$lc.src
$cfgDir = [string]$lc.cfgDir
$seed = [string]$lc.seed
$expectWindow = [int]$lc.expectWindow
$settleMs = [int]$lc.settleMs
$deployBase = [string]$lc.deployBase
$allowExternal = ([int]$lc.allowExternal -eq 1)
$guardPath = [string]$lc.guardPath
$exeName = [System.IO.Path]::GetFileName($deployExe)
function ConvertTo-WqlString([string]$value) {
    # WQL string literal: escape backslashes and single quotes with `\`
    # (SQL-style `''` doubling does NOT work in WQL). Windows file names cannot
    # contain a backslash or double quote, so this is sufficient for Name=.
    return "'" + ($value -replace '\\', '\\' -replace "'", "\'") + "'"
}
function Get-SameExeProcesses {
    @(Get-CimInstance Win32_Process -Filter ("Name=" + (ConvertTo-WqlString $exeName)) -ErrorAction SilentlyContinue |
        Where-Object { $_.ExecutablePath -ieq $deployExe })
}
$argsPath = [string]$lc.argsPath
if ([string]::IsNullOrWhiteSpace($guardPath) -or -not (Test-Path -LiteralPath $guardPath -PathType Leaf)) {
    throw "Windows path guard '$guardPath' is missing; refusing to deploy/launch"
}
. $guardPath
if ([string]::IsNullOrWhiteSpace($argsPath) -or -not (Test-Path -LiteralPath $argsPath -PathType Leaf)) {
    throw "app arguments JSON '$argsPath' is missing; refusing to launch without the scratch --config-dir"
}
try {
    $rawArgs = Get-Content -LiteralPath $argsPath -Raw -ErrorAction Stop
} catch {
    throw "could not read app arguments JSON '$argsPath': $($_.Exception.Message)"
}
if ($null -eq $rawArgs -or $rawArgs.Trim() -eq '') {
    throw "app arguments JSON '$argsPath' is empty; refusing to launch without the scratch --config-dir"
}
try {
    $parsed = $rawArgs | ConvertFrom-Json -ErrorAction Stop
} catch {
    throw "app arguments JSON '$argsPath' is invalid: $($_.Exception.Message)"
}
$argList = @()
if ($parsed -is [System.Array]) { $argList = @($parsed) }
elseif ($null -ne $parsed) { $argList = @([string]$parsed) }
if ($argList.Count -eq 0) {
    throw "app arguments JSON '$argsPath' contains no arguments; refusing to launch without the scratch --config-dir"
}
$appCfgDirs = @()
$sawConfigDir = $false
for ($i = 0; $i -lt $argList.Count; $i++) {
    $a = [string]$argList[$i]
    if ($a -eq '--config-dir') {
        if ($i + 1 -ge $argList.Count) { throw "app arguments: --config-dir has no value" }
        $v = [string]$argList[$i + 1]
        if ([string]::IsNullOrWhiteSpace($v) -or $v.StartsWith('--')) { throw "app arguments: --config-dir has no valid value" }
        $sawConfigDir = $true
        $appCfgDirs += $v
        $i++
    } elseif ($a.StartsWith('--config-dir=')) {
        $v = $a.Substring('--config-dir='.Length)
        if ([string]::IsNullOrWhiteSpace($v)) { throw "app arguments: --config-dir= has an empty value" }
        $sawConfigDir = $true
        $appCfgDirs += $v
    }
}
if (-not $sawConfigDir) {
    throw "app arguments JSON has no --config-dir; refusing to launch (the app would fall back to the production config dir)"
}
# Windows-side realpath preflight (resolves junctions/symlinks/8.3 aliases and
# re-checks installed-app / production-config / scratch-root containment)
# BEFORE creating directories, copying files or starting the process.
Assert-SsInstallPaths -DeployBase $deployBase -DeployExe $deployExe -ConfigDir $cfgDir -AllowExternal:$allowExternal -Seed $seed
foreach ($appCfg in $appCfgDirs) {
    Assert-SsInstallPaths -DeployBase $deployBase -DeployExe $deployExe -ConfigDir $appCfg -AllowExternal:$allowExternal
}
$driveRoot = [System.IO.Path]::GetPathRoot($deployExe)
if (-not (Test-Path -LiteralPath $driveRoot)) {
    throw "deploy drive '$driveRoot' does not exist; pass --deploy-dir or set SMOOTHSCROLL_WIN_DEPLOY_DIR (the default E:\SmoothScrollTest is machine-specific)"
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
function ConvertTo-QuotedArg([string]$a) {
    if ($a -notmatch '[\s"]') { return $a }
    # Windows CommandLineToArgvW rules: 2n backslashes before a quote become n
    # backslashes (quote is a delimiter); 2n+1 backslashes + quote become n
    # backslashes + a literal quote. Escape every backslash run before a quote
    # and double a trailing backslash run before the closing quote.
    $escaped = [regex]::Replace($a, '(\\*)"', '$1$1\"')
    $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
    return '"' + $escaped + '"'
}
$argLine = (@($argList) | ForEach-Object { ConvertTo-QuotedArg ([string]$_) }) -join ' '
$isQuery = $false
foreach ($a in $argList) {
    if ($a -eq '--version' -or $a -eq '-V' -or $a -eq '--help' -or $a -eq '-h') { $isQuery = $true }
}
$qout = ''
$qerr = ''
if ($isQuery) {
    # Query runs print to stdout/stderr and exit without opening a window. A
    # GUI-subsystem exe started via Start-Process does not echo to the caller's
    # console, so capture both streams to temp files and print them after the
    # process exits; a zero exit is success for a query run.
    $qbase = Join-Path ([System.IO.Path]::GetTempPath()) ("ss-query-{0}-{1}" -f $PID, [guid]::NewGuid().ToString('N'))
    $qout = "$qbase.out"
    $qerr = "$qbase.err"
    if ($argLine -ne '') {
        $rt = Start-Process -FilePath $deployExe -ArgumentList $argLine -PassThru -RedirectStandardOutput $qout -RedirectStandardError $qerr
    } else {
        $rt = Start-Process -FilePath $deployExe -PassThru -RedirectStandardOutput $qout -RedirectStandardError $qerr
    }
} elseif ($argLine -ne '') {
    $rt = Start-Process -FilePath $deployExe -ArgumentList $argLine -PassThru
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
        foreach ($p in @(Get-SameExeProcesses)) {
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
    $exitCode = $null
    try { if ($rt.WaitForExit(2000)) { $exitCode = $rt.ExitCode } } catch { $exitCode = $null }
    if ($isQuery) {
        foreach ($qf in @($qout, $qerr)) {
            if ($qf -ne '' -and (Test-Path -LiteralPath $qf)) {
                $qt = Get-Content -LiteralPath $qf -Raw -ErrorAction SilentlyContinue
                if ($qt) { Write-Output ($qt.TrimEnd()) }
                Remove-Item -LiteralPath $qf -Force -ErrorAction SilentlyContinue
            }
        }
        if ($null -eq $exitCode) { $exitCode = 0 }
        "status=exited_ok code=$exitCode"
        exit $exitCode
    }
    "status=exited_early code=$exitCode"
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
if [ ! -s "$LAUNCH_PS" ]; then
  echo "run-on-windows.sh: failed to write launch script '$LAUNCH_PS'" >&2
  exit 1
fi

echo "== deploy + launch =="
require_pwsh
LAUNCH_PS_WIN="$(wslpath -w "$LAUNCH_PS")"
if [ -z "$LAUNCH_PS_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map '$LAUNCH_PS'" >&2
  exit 1
fi
LAUNCH_OUT="$(pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$LAUNCH_PS_WIN" "$LAUNCH_CFG_WIN" 2>&1)"
LAUNCH_RC=$?
rm -f "$LAUNCH_PS" "$ARGS_JSON" "$LAUNCH_CFG"
echo "$LAUNCH_OUT"
if [ $LAUNCH_RC -ne 0 ]; then
  echo "run-on-windows.sh: launch/wait failed (rc=$LAUNCH_RC)" >&2
  exit $LAUNCH_RC
fi
CHILD_PID="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^PID=\([0-9][0-9]*\).*/\1/p' | head -1)"
UI_PID="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^UI_PID=\([0-9][0-9]*\).*/\1/p' | head -1)"
WINDOW_READY="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^window_ready=\([^ ]*\).*/\1/p' | head -1)"
EARLY_EXIT="$(printf '%s\n' "$LAUNCH_OUT" | sed -n 's/^status=exited_ok code=\([0-9][0-9]*\).*/\1/p' | head -1)"
[ -z "$UI_PID" ] && UI_PID=0
[ -z "$WINDOW_READY" ] && WINDOW_READY=False
if [ -z "$CHILD_PID" ]; then
  echo "run-on-windows.sh: could not read PID from launch output" >&2
  exit 1
fi
echo "runtime_pid=$CHILD_PID ui_child_pid=$UI_PID config_dir=$CONFIG_DIR"

SKIP_STEPS=0
if [ -n "$EARLY_EXIT" ]; then
  # Windowless query (--version/--help): the app printed and exited; there is
  # no window to capture and no process to stop.
  SKIP_STEPS=1
  echo "query_exit=$EARLY_EXIT (windowless query; skipping capture/stop)"
fi

FAILED=0
if [ "$SKIP_STEPS" != "1" ] && [ "$EXPECT_WINDOW" = "1" ] && [ "$WINDOW_READY" != "True" ]; then
  echo "run-on-windows.sh: expected window did not appear (window_ready=$WINDOW_READY); capture/stop will still run, but the script will exit non-zero" >&2
  FAILED=1
fi

# --- 2. capture screenshots (full desktop + cropped window) ---------------------------
if [ "$CAPTURE" = "1" ] && [ "$SKIP_STEPS" != "1" ]; then
  echo "== capture =="
  CAPTURE_PID="$CHILD_PID"
  if [ "$UI_PID" != "0" ]; then CAPTURE_PID="$UI_PID"; fi
  # Tray-only/no-window runs ask win-capture for a desktop-only capture; when a
  # window is expected, win-capture must find it (non-zero rc if it does not).
  FULL_ONLY=0
  if [ "$EXPECT_WINDOW" != "1" ]; then FULL_ONLY=1; fi
  CAPTURE_PS_WIN="$(wslpath -w "$SCRIPT_DIR/win-capture.ps1")"
  if [ -z "$CAPTURE_PS_WIN" ]; then
    echo "run-on-windows.sh: wslpath -w could not map win-capture.ps1" >&2
    CAP_RC=1
  else
    # -ExePath pins the deployed scratch exe: win-capture.ps1 then verifies the
    # requested PID and candidates by exact executable path, never by name alone.
    if [ "$FULL_ONLY" = "1" ]; then
      pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$CAPTURE_PS_WIN" \
          -OutDir "$SHOTS_WIN" -Tag "$TAG" -ProcessId "$CAPTURE_PID" -ExePath "$DEPLOY_EXE" -FullOnly 2>&1
      CAP_RC=$?
    else
      pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$CAPTURE_PS_WIN" \
          -OutDir "$SHOTS_WIN" -Tag "$TAG" -ProcessId "$CAPTURE_PID" -ExePath "$DEPLOY_EXE" 2>&1
      CAP_RC=$?
    fi
  fi
  if [ $CAP_RC -ne 0 ]; then
    echo "run-on-windows.sh: capture failed (rc=$CAP_RC)" >&2
    FAILED=1
  else
    # win-capture removed stale outputs before capturing, so rc=0 promises
    # fresh files: full always, window when a window was expected.
    declare -a EXPECTED_SHOTS=("${TAG}-full.png")
    if [ "$FULL_ONLY" = "0" ]; then EXPECTED_SHOTS+=("${TAG}-window.png"); fi
    for f in "${EXPECTED_SHOTS[@]}"; do
      if [ -z "$SHOTS_WSL" ] || [ ! -f "$SHOTS_WSL/$f" ]; then
        echo "run-on-windows.sh: expected fresh screenshot missing: ${SHOTS_WSL:-<Windows-only>}/$f" >&2
        FAILED=1
        continue
      fi
      if cp -f "$SHOTS_WSL/$f" "$OUT_DIR/$f"; then
        echo "copied=$OUT_DIR/$f"
      else
        echo "run-on-windows.sh: could not copy $SHOTS_WSL/$f to $OUT_DIR/" >&2
        FAILED=1
      fi
    done
  fi
fi

# --- 3. stop the runtime + its UI child (or keep both) --------------------------------
if [ "$SKIP_STEPS" = "1" ]; then
  echo "== stop =="
  echo "query run exited before any window; nothing to stop"
else
STOP_PS="$TMP_DIR/stop-${NAME}-$$.ps1"
STOP_CFG="$TMP_DIR/stop-cfg-${NAME}-$$.json"
python3 - "$STOP_CFG" "$DEPLOY_EXE" "$CHILD_PID" "$KEEP" <<'PY'
import json, sys
out, exe, rt, keep = sys.argv[1:5]
with open(out, "w", encoding="utf-8") as f:
    json.dump({"deployExe": exe, "rtPid": int(rt), "keep": int(keep)}, f)
PY
if [ $? -ne 0 ] || [ ! -s "$STOP_CFG" ]; then
  echo "run-on-windows.sh: could not write stop config '$STOP_CFG'" >&2
  exit 1
fi
STOP_CFG_WIN="$(wslpath -w "$STOP_CFG")"
if [ -z "$STOP_CFG_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map '$STOP_CFG'" >&2
  exit 1
fi
cat > "$STOP_PS" <<'PSEOF'
param([string]$ConfigPath)
$ErrorActionPreference = 'SilentlyContinue'
$sc = Get-Content -LiteralPath $ConfigPath -Raw | ConvertFrom-Json
if ($null -eq $sc) {
    "stop_error=missing stop config"
    exit 2
}
$exe = [string]$sc.deployExe
if ([string]::IsNullOrWhiteSpace($exe)) {
    "stop_error=missing deployExe in stop config"
    exit 2
}
$rtPid = [int]$sc.rtPid
$keep = [int]$sc.keep -eq 1
$exeName = [System.IO.Path]::GetFileName($exe)
function ConvertTo-WqlString([string]$value) {
    # WQL string literal: escape backslashes and single quotes with `\`
    # (SQL-style `''` doubling does NOT work in WQL). Windows file names cannot
    # contain a backslash or double quote, so this is sufficient for Name=.
    return "'" + ($value -replace '\\', '\\' -replace "'", "\'") + "'"
}
function Get-DeployProcs {
    @(Get-CimInstance Win32_Process -Filter ("Name=" + (ConvertTo-WqlString $exeName)) |
        Where-Object { $_.ExecutablePath -ieq $exe })
}
# Re-verify the PID parsed from the launch output still maps to the deployed exe
# before killing it; PIDs can be reused if the runtime exited in the meantime.
$rtVerified = $false
if ($rtPid -gt 0) {
    $rtInfo = @(Get-CimInstance Win32_Process -Filter "ProcessId=$rtPid" -ErrorAction SilentlyContinue)
    if ($rtInfo.Count -eq 1 -and [string]$rtInfo[0].ExecutablePath -ieq $exe) { $rtVerified = $true }
}
$pids = @(Get-DeployProcs | ForEach-Object { [int]$_.ProcessId })
"rt_pid=$rtPid rt_pid_verified=$rtVerified deploy_pids=$($pids -join ',')"
if ($keep) {
    "keeping_pids=$($pids -join ',') stop_both=Stop-Process -Id $($pids -join ',') -Force"
    return
}
# Stop the tray runtime first; its parent-PID watchdog closes the UI child within
# ~2 s. Any same-exe child still alive afterwards is stopped explicitly.
if ($rtPid -gt 0 -and $rtVerified) {
    Stop-Process -Id $rtPid -Force -ErrorAction SilentlyContinue
} elseif ($rtPid -gt 0) {
    "rt_pid_stop=skipped (PID $rtPid does not map to the deployed exe; using path-scoped processes only)"
}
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
if [ ! -s "$STOP_PS" ]; then
  echo "run-on-windows.sh: failed to write stop script '$STOP_PS'" >&2
  exit 1
fi
echo "== stop =="
require_pwsh
STOP_PS_WIN="$(wslpath -w "$STOP_PS")"
if [ -z "$STOP_PS_WIN" ]; then
  echo "run-on-windows.sh: wslpath -w could not map '$STOP_PS'" >&2
  exit 1
fi
STOP_OUT="$(pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$STOP_PS_WIN" "$STOP_CFG_WIN" 2>&1)"
STOP_RC=$?
rm -f "$STOP_PS" "$STOP_CFG"
echo "${STOP_OUT:-stop failed (rc=$STOP_RC)}"
if [ $STOP_RC -ne 0 ]; then
  echo "run-on-windows.sh: stop step failed (rc=$STOP_RC)" >&2
  FAILED=1
elif [ "$KEEP" = "1" ]; then
  if ! printf '%s\n' "$STOP_OUT" | grep -q '^keeping_pids='; then
    echo "run-on-windows.sh: stop step produced no keeping_pids line (keep mode)" >&2
    FAILED=1
  fi
else
  if ! printf '%s\n' "$STOP_OUT" | grep -q 'remaining_pids='; then
    echo "run-on-windows.sh: stop step produced no remaining_pids line" >&2
    FAILED=1
  else
    REMAINING_PIDS="$(printf '%s\n' "$STOP_OUT" | sed -n 's/.*remaining_pids=\(.*\)$/\1/p' | tail -1)"
    if [ -n "$REMAINING_PIDS" ]; then
      echo "run-on-windows.sh: deployed processes still running after stop: $REMAINING_PIDS" >&2
      FAILED=1
    fi
  fi
fi
fi

echo "== done =="
echo "deployed exe : $DEPLOY_EXE  (WSL: $EXE)"
echo "config dir   : $CONFIG_DIR (scratch; autostart reconciliation disabled)"
if [ "$SKIP_STEPS" = "1" ]; then
  echo "screenshots  : (not applicable; windowless query exited)"
elif [ "$CAPTURE" = "1" ] && [ "$FULL_ONLY" = "1" ]; then
  echo "screenshots  : $OUT_DIR/${TAG}-full.png (desktop only; no window expected)"
elif [ "$CAPTURE" = "1" ]; then
  echo "screenshots  : $OUT_DIR/${TAG}-full.png, $OUT_DIR/${TAG}-window.png"
else
  echo "screenshots  : (capture skipped with --no-capture)"
fi
if [ "$FAILED" -ne 0 ]; then
  echo "run-on-windows.sh: FAILED — window/capture/stop checks reported errors above" >&2
  exit 1
fi
exit 0
