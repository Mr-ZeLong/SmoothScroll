#!/usr/bin/env bash
# SmoothScroll — convenience wrapper: cross-build the repo-root app for Windows.
#
# Usage:
#   scripts/build-windows.sh [extra cargo args...]
#   scripts/build-windows.sh --bin smoothscroll-app --locked
#
# Equivalent to:
#   source scripts/windows-env.sh && cargo build --release "$@"
# Output: target/x86_64-pc-windows-gnu/release/<bin>.exe
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/windows-env.sh
source "$SCRIPT_DIR/windows-env.sh"
cd "$SCRIPT_DIR/.."
exec cargo build --release --locked "$@"
