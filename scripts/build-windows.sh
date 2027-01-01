#!/usr/bin/env bash
# SmoothScroll — convenience wrapper: cross-build the repo-root app for Windows.
#
# Usage:
#   scripts/build-windows.sh [extra cargo args...]
#   scripts/build-windows.sh --bin smoothscroll-app
#   scripts/build-windows.sh -h | --help        show this usage without building
#
# Builds the Windows release of the app with the bundled toolchain (--locked,
# explicit --target x86_64-pc-windows-gnu -p smoothscroll-app --bin
# smoothscroll-app), then verifies the embedded PE resources (manifest markers,
# VERSIONINFO FileDescription/LegalCopyright/version, manifest identity version,
# .rsrc; the expected version comes from the workspace Cargo.toml), copies the
# app to dist/smoothscroll-native.exe (or $SMOOTHSCROLL_DIST_DIR) and prints its
# SHA-256 (local distribution; no CI/release publishing).
#
# Extra args are passed through (e.g. --offline/--features), except ones that
# could make cargo build something other than the app or write it elsewhere:
# --target/--target-dir/--profile/--manifest-path/--config, -p/--package,
# --bin (other than `smoothscroll-app`), -Z*, and target selectors
# (--lib/--bins/--tests/--benches/--examples/--all-targets) are rejected with
# exit 2. The previous app exe is removed before building, so a stale artifact
# can never be copied/published with exit 0.
# Output: ${CARGO_TARGET_DIR:-target}/x86_64-pc-windows-gnu/release/smoothscroll-app.exe
#         dist/smoothscroll-native.exe
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Extra args are passed through, except ones that could select a different
# package/bin/target or redirect the artifact (this wrapper always builds
# `-p smoothscroll-app --bin smoothscroll-app --target x86_64-pc-windows-gnu`).
# Parse/validate args (and handle --help) BEFORE sourcing windows-env.sh so
# `scripts/build-windows.sh --help` works on a fresh clone without a toolchain.
declare -a EXTRA_ARGS=()
reject_arg() {
  echo "build-windows.sh: '$1' is not supported (this wrapper always builds -p smoothscroll-app --bin smoothscroll-app --target ${SMOOTHSCROLL_WIN_TARGET:-x86_64-pc-windows-gnu} in release)" >&2
  exit 2
}
while [ $# -gt 0 ]; do
  arg="$1"
  case "$arg" in
    -h|--help)
      # Handle help before touching any target artifact: --help used to be
      # passed through to cargo (which prints help and exits 0), after the
      # previous app exe had already been deleted, so the wrapper then failed
      # with "expected exe was not produced".
      awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"
      exit 0 ;;
    --target|--target=*|--target-dir|--target-dir=*|--profile|--profile=*|\
    --manifest-path|--manifest-path=*|--config|--config=*|-Z*|\
    --lib|--bins|--tests|--benches|--examples|--all-targets)
      reject_arg "$arg" ;;
    -p|--package)
      if [ $# -ge 2 ] && [ "$2" = "smoothscroll-app" ]; then
        shift 2 # redundant: this wrapper always passes -p smoothscroll-app
      else
        reject_arg "$arg${2:+ $2}"
      fi ;;
    -p=*|--package=*)
      val="${arg#*=}"
      if [ "$val" = "smoothscroll-app" ]; then shift; else reject_arg "$arg"; fi ;;
    --bin)
      if [ $# -ge 2 ] && [ "$2" = "smoothscroll-app" ]; then
        shift 2 # redundant: this wrapper always passes --bin smoothscroll-app
      else
        reject_arg "$arg${2:+ $2}"
      fi ;;
    --bin=*)
      val="${arg#--bin=}"
      if [ "$val" = "smoothscroll-app" ]; then shift; else reject_arg "$arg"; fi ;;
    --locked|--release) shift ;; # always passed below
    --)
      reject_arg "--" ;;
    *)
      EXTRA_ARGS+=("$arg"); shift ;;
  esac
done

# shellcheck source=scripts/windows-env.sh
source "$SCRIPT_DIR/windows-env.sh"
cd "$SCRIPT_DIR/.."

# Resolve the artifact path before building. Respect CARGO_TARGET_DIR (cargo
# resolves a relative value against this cwd, which is the repo root here) so
# a redirected target dir cannot make the script copy a stale exe from an
# earlier build in ./target.
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
TARGET_DIR="${TARGET_DIR%/}"
APP="$TARGET_DIR/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"

# Remove the previous app artifact first: even if extra args or a future cargo
# flag made the build produce only something else, the presence check below
# can then never pass on a stale exe from an earlier build.
rm -f -- "$APP"

cargo build --release --locked --target "$SMOOTHSCROLL_WIN_TARGET" \
  -p smoothscroll-app --bin smoothscroll-app \
  ${EXTRA_ARGS[@]+"${EXTRA_ARGS[@]}"}

if [ ! -f "$APP" ]; then
  # Never exit 0 without updating dist/: an unexpected build path would
  # otherwise leave the previous dist/smoothscroll-native.exe in place and
  # look like a successful build.
  echo "build-windows.sh: expected $APP was not produced; dist/ was NOT updated" >&2
  exit 1
fi

# Verify the PE resources before publishing: build.rs hard-fails release builds
# without a resource compiler, but also catch a compiler that silently produced
# an object without the manifest/version info, or one whose version resources
# disagree with the workspace Cargo.toml (the source build.rs reads via
# CARGO_PKG_VERSION).
if ! python3 - "$APP" "Cargo.toml" <<'PY'
import re
import sys

exe_path, cargo_path = sys.argv[1], sys.argv[2]
data = open(exe_path, "rb").read()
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

try:
    cargo_text = open(cargo_path, encoding="utf-8").read()
except OSError as err:
    missing.append("workspace Cargo.toml version source (%s)" % err)
    cargo_text = ""
version = None
section = re.search(r"(?ms)^\[workspace\.package\]\s*\n(.*?)(?=^\[|\Z)", cargo_text)
if section:
    match = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
    if match:
        version = match.group(1)
if not version:
    missing.append("workspace version in Cargo.toml")
else:
    if version.encode("utf-16le") not in data:
        missing.append("VERSIONINFO version %s" % version)
    core = re.split(r"[-+]", version, maxsplit=1)[0]
    quad = [0, 0, 0, 0]
    for idx, part in enumerate(core.split(".")[:4]):
        if part.isdigit():
            quad[idx] = int(part)
    manifest_version = ".".join(str(x) for x in quad)
    if ('version="%s"' % manifest_version).encode("ascii") not in data:
        missing.append("manifest assemblyIdentity version %s" % manifest_version)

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
