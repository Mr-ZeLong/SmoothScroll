#!/usr/bin/env bash
# SmoothScroll — convenience wrapper: cross-build the repo-root app for Windows.
#
# Usage:
#   scripts/build-windows.sh [extra cargo args...]
#   scripts/build-windows.sh --bin smoothscroll-app --locked
#
# Builds the Windows release with the bundled toolchain (--locked), then
# copies the app to the canonical dist/smoothscroll-native.exe and prints its
# SHA-256 (local distribution; no CI/release publishing).
# Output: target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe
#         dist/smoothscroll-native.exe
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/windows-env.sh
source "$SCRIPT_DIR/windows-env.sh"
cd "$SCRIPT_DIR/.."
cargo build --release --locked "$@"
APP="target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"
if [ -f "$APP" ]; then
  mkdir -p dist
  cp -f "$APP" dist/smoothscroll-native.exe
  echo "dist/smoothscroll-native.exe sha256: $(sha256sum dist/smoothscroll-native.exe | cut -d' ' -f1)"
fi
