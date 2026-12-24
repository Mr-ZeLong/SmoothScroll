#!/usr/bin/env bash
# SmoothScroll — convenience wrapper: cross-build the repo-root app for Windows.
#
# Usage:
#   scripts/build-windows.sh [extra cargo args...]
#   scripts/build-windows.sh --bin smoothscroll-app
#
# Builds the Windows release with the bundled toolchain (--locked), then
# verifies the embedded PE resources (manifest markers, VERSIONINFO, .rsrc),
# copies the app to dist/smoothscroll-native.exe (or $SMOOTHSCROLL_DIST_DIR)
# and prints its SHA-256 (local distribution; no CI/release publishing).
# Output: ${CARGO_TARGET_DIR:-target}/x86_64-pc-windows-gnu/release/smoothscroll-app.exe
#         dist/smoothscroll-native.exe
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/windows-env.sh
source "$SCRIPT_DIR/windows-env.sh"
cd "$SCRIPT_DIR/.."

# Extra args are passed through, except ones that would send the artifact to a
# path this script does not copy from (or duplicate the always-on --locked).
declare -a EXTRA_ARGS=()
for arg in "$@"; do
  case "$arg" in
    --target|--target=*|--target-dir|--target-dir=*|--profile|--profile=*)
      echo "build-windows.sh: '$arg' is not supported (this wrapper always builds target/<triple>/release/smoothscroll-app.exe)" >&2
      exit 2 ;;
    --locked) ;; # already passed below
    *) EXTRA_ARGS+=("$arg") ;;
  esac
done

cargo build --release --locked ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}

# Respect CARGO_TARGET_DIR (cargo resolves a relative value against this cwd,
# which is the repo root here) so a redirected target dir cannot make the
# script copy a stale exe from an earlier build in ./target.
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
TARGET_DIR="${TARGET_DIR%/}"
APP="$TARGET_DIR/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"
if [ ! -f "$APP" ]; then
  # Never exit 0 without updating dist/: a renamed bin target or an unexpected
  # build path would otherwise leave the previous dist/smoothscroll-native.exe
  # in place and look like a successful build.
  echo "build-windows.sh: expected $APP was not produced; dist/ was NOT updated" >&2
  exit 1
fi

# Verify the PE resources before publishing: build.rs hard-fails release builds
# without a resource compiler, but also catch a compiler that silently produced
# an object without the manifest/version info.
if ! python3 - "$APP" <<'PY'
import sys

data = open(sys.argv[1], "rb").read()
missing = []
if b".rsrc" not in data:
    missing.append(".rsrc section")
for marker in (b"PerMonitorV2", b"longPathAware", b"asInvoker"):
    if marker not in data:
        missing.append(marker.decode())
if "SmoothScroll native".encode("utf-16le") not in data:
    missing.append("VERSIONINFO FileDescription")
if "FSL-1.1-Apache-2.0; see LICENSE".encode("utf-16le") not in data:
    missing.append("VERSIONINFO LegalCopyright")
if missing:
    print("missing PE resources: " + ", ".join(missing), file=sys.stderr)
    sys.exit(1)
PY
then
  echo "build-windows.sh: $APP is missing expected PE resources; distribution copy was NOT updated" >&2
  exit 1
fi

DIST_DIR="${SMOOTHSCROLL_DIST_DIR:-dist}"
DIST_DIR="${DIST_DIR%/}"
mkdir -p "$DIST_DIR"
cp -f "$APP" "$DIST_DIR/smoothscroll-native.exe"
echo "$DIST_DIR/smoothscroll-native.exe sha256: $(sha256sum "$DIST_DIR/smoothscroll-native.exe" | cut -d' ' -f1)"
# VERSIONINFO LegalCopyright and the bundled fonts point at these files; include
# them with any redistribution (dist/ itself only holds the exe).
echo "note: include LICENSE and THIRD-PARTY-NOTICES.md with redistributed binaries"
