#!/usr/bin/env bash
# SmoothScroll — Windows cross-build environment (WSL2 Ubuntu, no sudo, no admin).
#
# Usage:   source scripts/windows-env.sh      (or: . scripts/windows-env.sh)
# Then:    cargo build --release              (cross-builds x86_64-pc-windows-gnu)
#
# What this sets up:
#   * RUSTUP_HOME / CARGO_HOME  -> self-contained toolchain under the toolchain root
#   * PATH                      -> cargo/rustc (rustup proxies) + Linux MinGW-w64 binutils/gcc
#   * linker/ar for x86_64-pc-windows-gnu -> extracted Ubuntu mingw-w64 cross toolchain
#   * CARGO_BUILD_TARGET        -> x86_64-pc-windows-gnu (so plain `cargo build --release` works)
#
# Toolchain root discovery order (override with SMOOTHSCROLL_TOOLCHAIN_ROOT):
#   1. $SMOOTHSCROLL_TOOLCHAIN_ROOT
#   2. <repo>/.research/env/toolchain        (current, workspace-local)
#   3. $HOME/.local/share/smoothscroll-rs    (durable alternative for non-sandboxed shells)
# RUSTUP_HOME/CARGO_HOME are always exported to the chosen root, so any pre-existing
# $HOME/.rustup or $HOME/.cargo from an earlier setup is ignored by this script.
#
# This file is safe to source multiple times and from any directory.
# It does NOT install anything; run scripts/setup-windows-build.sh (once) for that.

# --- resolve repo root from this script's location ---------------------------------
if [ -n "${BASH_SOURCE[0]:-}" ]; then
  _ss_env_src="${BASH_SOURCE[0]}"
else
  _ss_env_src="$0"
fi
_ss_script_dir="$(cd "$(dirname "$_ss_env_src")" && pwd)"
SMOOTHSCROLL_REPO_ROOT="$(cd "$_ss_script_dir/.." && pwd)"
export SMOOTHSCROLL_REPO_ROOT

# --- locate toolchain root ---------------------------------------------------------
if [ -z "${SMOOTHSCROLL_TOOLCHAIN_ROOT:-}" ]; then
  for _ss_cand in \
    "$SMOOTHSCROLL_REPO_ROOT/.research/env/toolchain" \
    "$HOME/.local/share/smoothscroll-rs"; do
    if [ -d "$_ss_cand/rustup/toolchains" ] || [ -d "$_ss_cand/mingw-linux/usr/bin" ]; then
      SMOOTHSCROLL_TOOLCHAIN_ROOT="$_ss_cand"
      break
    fi
  done
fi
if [ -z "${SMOOTHSCROLL_TOOLCHAIN_ROOT:-}" ] || [ ! -d "$SMOOTHSCROLL_TOOLCHAIN_ROOT" ]; then
  echo "windows-env.sh: toolchain not found. Run scripts/setup-windows-build.sh first" >&2
  echo "  (or set SMOOTHSCROLL_TOOLCHAIN_ROOT to an installed toolchain root)." >&2
  unset _ss_env_src _ss_script_dir _ss_cand
  return 1 2>/dev/null || exit 1
fi
export SMOOTHSCROLL_TOOLCHAIN_ROOT

# --- Rust toolchain (rustup + cargo/rustc + x86_64-pc-windows-gnu std) ---------------
export RUSTUP_HOME="$SMOOTHSCROLL_TOOLCHAIN_ROOT/rustup"
export CARGO_HOME="$SMOOTHSCROLL_TOOLCHAIN_ROOT/cargo"

# --- Linux-hosted MinGW-w64 cross linker (ELF binaries: fast, real Linux paths) ------
# Extracted from Ubuntu 24.04 packages: gcc-mingw-w64-x86-64-posix (GCC 13.2),
# binutils-mingw-w64-x86-64 (2.41), mingw-w64-x86-64-dev (11.0.1, UCRT/msvcrt headers).
# NOTE: the Windows WinLibs gcc under toolchain/winlibs/ is NOT usable as a Linux
# cross-linker (PE binary, cannot consume /home/... paths); it is kept only as an
# optional Windows-native toolchain. See docs/research/windows-env.md.
export SMOOTHSCROLL_MINGW_BIN="$SMOOTHSCROLL_TOOLCHAIN_ROOT/mingw-linux/usr/bin"
if [ ! -x "$SMOOTHSCROLL_MINGW_BIN/x86_64-w64-mingw32-gcc-posix" ]; then
  echo "windows-env.sh: missing $SMOOTHSCROLL_MINGW_BIN/x86_64-w64-mingw32-gcc-posix" >&2
  unset _ss_env_src _ss_script_dir _ss_cand
  return 1 2>/dev/null || exit 1
fi
export SMOOTHSCROLL_MINGW_GCC="$SMOOTHSCROLL_MINGW_BIN/x86_64-w64-mingw32-gcc-posix"
export SMOOTHSCROLL_MINGW_AR="$SMOOTHSCROLL_MINGW_BIN/x86_64-w64-mingw32-ar"
export SMOOTHSCROLL_WIN_TARGET="x86_64-pc-windows-gnu"

export PATH="$CARGO_HOME/bin:$SMOOTHSCROLL_MINGW_BIN:$PATH"

# --- Cargo config via env (so no root .cargo/config.toml is required) ----------------
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$SMOOTHSCROLL_MINGW_GCC"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_AR="$SMOOTHSCROLL_MINGW_AR"
# Used by the `cc` crate if any C/C++ dependency is ever built for the Windows target:
export CC_x86_64_pc_windows_gnu="$SMOOTHSCROLL_MINGW_GCC"
export CXX_x86_64_pc_windows_gnu="$SMOOTHSCROLL_MINGW_BIN/x86_64-w64-mingw32-g++-posix"
export AR_x86_64_pc_windows_gnu="$SMOOTHSCROLL_MINGW_AR"

# --- Default cargo target: cross-build to Windows even without --target --------------
# Override/disable for the rare host-only command:  CARGO_BUILD_TARGET= cargo check
export CARGO_BUILD_TARGET="${CARGO_BUILD_TARGET:-$SMOOTHSCROLL_WIN_TARGET}"

# --- Windows-side scratch/deploy dir for run/test scripts (writable from Windows) ----
# NOT inside the installed app folder (E:\SmoothScrollRust on the dev machine) and NOT
# its settings. The default E:\SmoothScrollTest is machine-specific; override with
# SMOOTHSCROLL_WIN_DEPLOY_DIR or `run-on-windows.sh --deploy-dir`.
export SMOOTHSCROLL_WIN_DEPLOY_DIR="${SMOOTHSCROLL_WIN_DEPLOY_DIR:-E:\\SmoothScrollTest}"

# --- friendly reminder of the two most useful commands --------------------------------
# The real app (repo root):   cargo build --release
#   -> target/x86_64-pc-windows-gnu/release/<name>.exe
# Hello validation app:       (cd .research/env/hello && cargo build --release)
#   -> .research/env/hello/target/x86_64-pc-windows-gnu/release/hello.exe
# Deploy + run + screenshot:  scripts/run-on-windows.sh <exe> [args...]
#   (real-app CLI; for hello see docs/research/windows-env.md §6.2)

unset _ss_env_src _ss_script_dir _ss_cand
