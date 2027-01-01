#!/usr/bin/env bash
# SmoothScroll — one-command local verification gate.
#
# Usage:
#   scripts/verify.sh            run the full baseline
#   scripts/verify.sh -h|--help  show this help
#
# Runs, from the repository root:
#   1. cargo fmt --all -- --check
#   2. core clippy: env -u CARGO_BUILD_TARGET cargo clippy -p smoothscroll-core
#      --all-targets --locked -- -D warnings
#   3. workspace clippy: cargo clippy --workspace --all-targets --locked
#      --target x86_64-pc-windows-gnu -- -D warnings
#   4. package tests per README (host core with CARGO_BUILD_TARGET unset so the
#      Linux target is used; Windows-target platform/app/probe suites use the
#      cross target exported by scripts/windows-env.sh)
#   5. font coverage (+ --self-test) and app.ico consistency checks
#   6. cargo check --workspace --all-targets --locked
#      --target x86_64-pc-windows-gnu
#
# Requires the bundled cross toolchain (source scripts/windows-env.sh is done
# by this script; run scripts/setup-windows-build.sh once if missing). Set
# VERIFY_OFFLINE=1 to pass --offline to cargo commands.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
cd "$REPO_ROOT" || exit 2

usage() {
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"
}

for arg in "$@"; do
  case "$arg" in
    -h|--help) usage; exit 0 ;;
    *) echo "verify.sh: unknown option: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# shellcheck source=scripts/windows-env.sh
if ! source "$SCRIPT_DIR/windows-env.sh"; then
  echo "verify.sh: cross toolchain not available; run scripts/setup-windows-build.sh first" >&2
  exit 2
fi
WIN_TARGET="${SMOOTHSCROLL_WIN_TARGET:-x86_64-pc-windows-gnu}"
OFFLINE=()
if [ "${VERIFY_OFFLINE:-0}" = "1" ]; then
  OFFLINE=(--offline)
fi

PASS=0
FAIL=0
declare -a FAILED=()

run_check() { # <label> <cmd...>
  local label="$1"; shift
  echo
  echo "== $label =="
  "$@"
  local rc=$?
  if [ "$rc" -eq 0 ]; then
    PASS=$((PASS + 1))
    echo "PASS  $label"
  else
    FAIL=$((FAIL + 1))
    FAILED+=("$label (rc=$rc)")
    echo "FAIL  $label (rc=$rc)"
  fi
}

run_check "cargo fmt --all -- --check" \
  cargo fmt --all -- --check

run_check "core clippy -D warnings" \
  env -u CARGO_BUILD_TARGET cargo clippy -p smoothscroll-core \
    --all-targets --locked ${OFFLINE[@]+"${OFFLINE[@]}"} -- -D warnings

run_check "workspace clippy -D warnings (Windows target)" \
  cargo clippy --workspace --all-targets --target "$WIN_TARGET" \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"} -- -D warnings

run_check "core tests (host: units + oracle vectors)" \
  env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-core \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"}

run_check "platform tests (Windows target)" \
  cargo test -p smoothscroll-platform --lib \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"}

run_check "platform host-pure tests (Linux target)" \
  env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-platform --lib \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"}

run_check "app tests (Windows target: unit + build-support)" \
  cargo test -p smoothscroll-app \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"}

run_check "probe unit tests (Windows target)" \
  cargo test -p smoothscroll-probe \
    --locked ${OFFLINE[@]+"${OFFLINE[@]}"}

run_check "font coverage" \
  python3 scripts/check-font-coverage.py

run_check "font coverage --self-test" \
  python3 scripts/check-font-coverage.py --self-test

run_check "app.ico consistency" \
  python3 scripts/gen-app-ico.py --check

run_check "cargo check workspace (all targets, $WIN_TARGET)" \
  cargo check --workspace --all-targets --locked \
    --target "$WIN_TARGET" ${OFFLINE[@]+"${OFFLINE[@]}"}

echo
echo "======================================================================"
echo "verify: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then
  echo "FAILED:"
  for item in "${FAILED[@]}"; do
    echo "  - $item"
  done
  exit 1
fi
echo "verify: OK"
