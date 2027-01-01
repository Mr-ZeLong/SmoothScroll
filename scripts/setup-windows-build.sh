#!/usr/bin/env bash
# SmoothScroll — install the self-contained Windows cross-build toolchain.
#
# No sudo, no admin, nothing in $HOME required: everything goes into one root dir
# (default: <repo>/.research/env/toolchain; override SMOOTHSCROLL_TOOLCHAIN_ROOT).
#
# What gets installed:
#   1. rustup + pinned Rust (rustc/cargo 1.100.1, override with
#      SMOOTHSCROLL_RUST_VERSION) with the x86_64-pc-windows-gnu standard
#      library + rustfmt/clippy, using the pinned rustup-init binary from
#      https://static.rust-lang.org/rustup/archive/<version>/ (version + SHA-256
#      in scripts/toolchain.lock) -> <root>/{rustup,cargo}
#   2. Linux-hosted MinGW-w64 cross toolchain from Ubuntu 24.04 (noble) packages,
#      downloaded with `apt-get download` (no root) and unpacked with dpkg-deb -x:
#        gcc-mingw-w64-x86-64-posix  (GCC 13.2, C linker driver)
#        binutils-mingw-w64-x86-64   (ld/dlltool/ar 2.41)
#        mingw-w64-x86-64-dev        (headers, CRT objects, system import libs)
#        gcc-mingw-w64-x86-64-posix-runtime, gcc-mingw-w64-base, mingw-w64-common
#      Package versions, architectures and SHA-256 hashes are pinned in
#      scripts/toolchain.lock; a changed Ubuntu archive package fails the
#      bootstrap before extraction instead of silently installing different files.
#      -> <root>/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix
#      This is the linker rustc invokes; it is an ELF binary, so it consumes Linux
#      paths natively (the Windows WinLibs gcc cannot do that from WSL).
#   3. Optional: WinLibs GCC 14.2 UCRT (Windows-native, kept as a fallback only) when
#      SMOOTHSCROLL_WITH_WINLIBS=1. Not needed for cross builds.
#
# Usage:
#   scripts/setup-windows-build.sh [--check] [--write-config] [--with-winlibs]
#
#   --check         only verify the existing installation (fast, no downloads):
#                   pinned cargo/rustc versions, Windows-target std rlibs,
#                   runnable gcc/ld/ar, MinGW headers/CRT/libgcc and cached
#                   MinGW .deb downloads against scripts/toolchain.lock
#   --write-config  also write <repo>/.cargo/config.toml with absolute linker paths
#                   (optional: sourcing scripts/windows-env.sh already exports the
#                   same settings as CARGO_* env vars and needs no config file)
#   --with-winlibs  also download + verify + extract WinLibs (247 MB zip, ~860 MB)
#
# Idempotent: already-installed pieces are skipped.
# Requires: curl, unzip, dpkg-deb, and `apt-get download` working for Ubuntu noble
# (the image ships with usable apt lists; no root needed for `apt-get download`).
# Downloads go to <root>/downloads/. Pins live in scripts/toolchain.lock:
# update that file after reviewing new rustup/Ubuntu artefacts.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT="${SMOOTHSCROLL_TOOLCHAIN_ROOT:-$REPO_ROOT/.research/env/toolchain}"
RUST_VERSION="${SMOOTHSCROLL_RUST_VERSION:-1.100.1}"
CHECK_ONLY=0
WRITE_CONFIG=0
WITH_WINLIBS="${SMOOTHSCROLL_WITH_WINLIBS:-0}"

for arg in "$@"; do
  case "$arg" in
    --check) CHECK_ONLY=1 ;;
    --write-config) WRITE_CONFIG=1 ;;
    --with-winlibs) WITH_WINLIBS=1 ;;
    -h|--help) awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "setup-windows-build.sh: unknown option: $arg" >&2; exit 2 ;;
  esac
done

ROOT="${ROOT%/}"
RUSTUP_DIR="$ROOT/rustup"
CARGO_DIR="$ROOT/cargo"
MINGW_DIR="$ROOT/mingw-linux"
MINGW_GCC="$MINGW_DIR/usr/bin/x86_64-w64-mingw32-gcc-posix"
MINGW_LD="$MINGW_DIR/usr/bin/x86_64-w64-mingw32-ld"
MINGW_AR="$MINGW_DIR/usr/bin/x86_64-w64-mingw32-ar"
MINGW_INCLUDE="$MINGW_DIR/usr/x86_64-w64-mingw32/include/windows.h"
MINGW_CRT="$MINGW_DIR/usr/x86_64-w64-mingw32/lib/libmingw32.a"
MINGW_CRTSTUB="$MINGW_DIR/usr/x86_64-w64-mingw32/lib/crt2.o"
DL_DIR="$ROOT/downloads"
# Export the bundled homes for the whole script: the rustup proxies in
# `cargo/bin` resolve against RUSTUP_HOME, so without these `check_installation`
# would silently inspect `~/.rustup` (or fail on an unusable HOME) instead of
# the bundled toolchain.
export RUSTUP_HOME="$RUSTUP_DIR"
export CARGO_HOME="$CARGO_DIR"

# Active/default toolchain name from rustup's settings.toml (fallback: the
# rustup proxy's `show active-toolchain`). Never "any toolchain directory":
# a stale/other toolchain must not make the checks pass for the active one.
default_toolchain_name() {
  local settings="$RUSTUP_DIR/settings.toml" name=""
  if [ -f "$settings" ]; then
    name="$(sed -n 's/^[[:space:]]*default_toolchain[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$settings" | head -1)"
  fi
  if [ -z "$name" ] && [ -x "$CARGO_DIR/bin/rustup" ]; then
    name="$(RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/rustup" show active-toolchain 2>/dev/null | awk '{print $1}' | head -1)"
  fi
  [ -n "$name" ] || return 1
  printf '%s' "$name"
}

active_toolchain_dir() {
  local name dir
  name="$(default_toolchain_name)" || return 1
  dir="$RUSTUP_DIR/toolchains/$name"
  if [ ! -d "$dir" ] && [ ! -d "$RUSTUP_DIR/toolchains/${name}-x86_64-unknown-linux-gnu" ]; then
    return 1
  fi
  if [ ! -d "$dir" ]; then
    dir="$RUSTUP_DIR/toolchains/${name}-x86_64-unknown-linux-gnu"
  fi
  printf '%s' "$dir"
}

# True when the active/default Linux-hosted toolchain has the Windows GNU std.
# Requires the actual std/core rlibs, not just the target directory: a partial
# rustup download leaves an empty `lib/rustlib/x86_64-pc-windows-gnu` dir.
has_win_target() {
  local d
  d="$(active_toolchain_dir)" || return 1
  compgen -G "$d/lib/rustlib/x86_64-pc-windows-gnu/lib/libstd-*.rlib" >/dev/null &&
    compgen -G "$d/lib/rustlib/x86_64-pc-windows-gnu/lib/libcore-*.rlib" >/dev/null
}

# True when the installed cargo/rustc proxies report the pinned version.
toolchain_version_matches() {
  [ -x "$CARGO_DIR/bin/cargo" ] && [ -x "$CARGO_DIR/bin/rustc" ] || return 1
  local co ro
  co="$(RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/cargo" --version 2>/dev/null || true)"
  ro="$(RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/rustc" --version 2>/dev/null || true)"
  case "$co" in
    "cargo $RUST_VERSION "*) ;;
    *) return 1 ;;
  esac
  case "$ro" in
    "rustc $RUST_VERSION "*) ;;
    *) return 1 ;;
  esac
  return 0
}

# True when the extracted Linux-hosted MinGW-w64 cross toolchain can actually
# compile/link: gcc/ld/ar run, headers + CRT import lib + startup object exist,
# and gcc resolves its own libgcc.a. A partial `dpkg-deb -x` (or a missing
# binutils package) must fail `--check` instead of reporting RESULT: OK.
mingw_complete() {
  [ -x "$MINGW_GCC" ] && [ -x "$MINGW_LD" ] && [ -x "$MINGW_AR" ] || return 1
  [ -f "$MINGW_INCLUDE" ] && [ -f "$MINGW_CRT" ] && [ -f "$MINGW_CRTSTUB" ] || return 1
  "$MINGW_GCC" --version >/dev/null 2>&1 || return 1
  "$MINGW_LD" --version >/dev/null 2>&1 || return 1
  "$MINGW_AR" --version >/dev/null 2>&1 || return 1
  local gcclib
  gcclib="$("$MINGW_GCC" -print-file-name=libgcc.a 2>/dev/null || true)"
  [ -n "$gcclib" ] && [ -f "$gcclib" ]
}

# $CARGO_DIR/bin/{rustfmt,cargo-clippy} are rustup proxy symlinks created by
# rustup-init, so `-x` is true even when the components are not installed.
# Check the real toolchain binaries added by the rustfmt/clippy components in
# the active/default toolchain (not any toolchain glob).
has_components() {
  local d
  d="$(active_toolchain_dir)" || return 1
  [ -x "$d/bin/rustfmt" ] && [ -x "$d/bin/cargo-clippy" ]
}

# Ubuntu 24.04 (noble) packages needed for a working Linux-hosted MinGW-w64 linker.
MINGW_PKGS=(
  gcc-mingw-w64-x86-64-posix
  gcc-mingw-w64-x86-64-posix-runtime
  gcc-mingw-w64-base
  binutils-mingw-w64-x86-64
  mingw-w64-x86-64-dev
  mingw-w64-common
)
WINLIBS_TAG="14.2.0posix-12.0.0-ucrt-r3"
WINLIBS_ZIP="winlibs-x86_64-posix-seh-gcc-14.2.0-mingw-w64ucrt-12.0.0-r3.zip"
WINLIBS_URL="https://github.com/brechtsanders/winlibs_mingw/releases/download/${WINLIBS_TAG}/${WINLIBS_ZIP}"
WINLIBS_SHA256="88868d745b807f083a117ff69348d8bc021ad7389aa503379dbed1866efcaeb9"

# Supply-chain pins (rustup-init + MinGW .deb packages), loaded from
# scripts/toolchain.lock by load_lock below.
LOCK_FILE="$SCRIPT_DIR/toolchain.lock"
declare -A DEB_LOCK_VER=()
declare -A DEB_LOCK_ARCH=()
declare -A DEB_LOCK_SHA=()
RUSTUP_INIT_VERSION=""
RUSTUP_INIT_SHA256=""

log() { printf '\n== %s ==\n' "$*"; }
die() { echo "setup-windows-build.sh: $*" >&2; exit 1; }

load_lock() {
  [ -f "$LOCK_FILE" ] || die "missing toolchain lock file: $LOCK_FILE"
  local kind a b c d extra
  while read -r kind a b c d extra; do
    case "$kind" in
      ''|'#'*) continue ;;
      rustup-init)
        [ -z "$c" ] && [ -z "$d" ] && [ -z "$extra" ] || die "toolchain.lock: malformed rustup-init line"
        RUSTUP_INIT_VERSION="$a"
        RUSTUP_INIT_SHA256="$b" ;;
      deb)
        [ -n "$a" ] && [ -n "$b" ] && [ -n "$c" ] && [ -n "$d" ] && [ -z "$extra" ] || die "toolchain.lock: malformed deb line for '$a'"
        DEB_LOCK_VER["$a"]="$b"
        DEB_LOCK_ARCH["$a"]="$c"
        DEB_LOCK_SHA["$a"]="$d" ;;
      *) die "toolchain.lock: unknown entry kind '$kind'" ;;
    esac
  done < "$LOCK_FILE"
  [ -n "$RUSTUP_INIT_VERSION" ] && [ -n "$RUSTUP_INIT_SHA256" ] || die "toolchain.lock: rustup-init pin missing"
  local pkg
  for pkg in "${MINGW_PKGS[@]}"; do
    [ -n "${DEB_LOCK_SHA[$pkg]:-}" ] || die "toolchain.lock: missing pin for MinGW package '$pkg'"
  done
}

# Verify the cached/downloaded .deb files against scripts/toolchain.lock.
# Returns 0 only when every pinned package exists with the expected SHA-256.
verify_debs() {
  local dir="$1" ok=0 pkg ver arch want f got
  for pkg in "${MINGW_PKGS[@]}"; do
    ver="${DEB_LOCK_VER[$pkg]}"
    arch="${DEB_LOCK_ARCH[$pkg]}"
    want="${DEB_LOCK_SHA[$pkg]}"
    f="$dir/${pkg}_${ver}_${arch}.deb"
    if [ ! -f "$f" ]; then
      echo "MISSING: $f (expected pinned $pkg $ver $arch)"
      ok=1
      continue
    fi
    got="$(sha256sum "$f" | awk '{print $1}')"
    if [ "$got" != "$want" ]; then
      echo "MISMATCH: $pkg $ver $arch: got sha256 $got, expected $want"
      ok=1
    else
      echo "pin ok: $pkg $ver $arch ($want)"
    fi
  done
  return "$ok"
}

# Load the supply-chain lock before any mode (the --check path verifies cached
# .deb downloads against it; the install path enforces it during downloads).
load_lock

# ---------------------------------------------------------------------------
# Checking helpers
# ---------------------------------------------------------------------------
check_installation() {
  local ok=0
  log "toolchain check ($ROOT)"
  if [ -x "$CARGO_DIR/bin/cargo" ]; then
    local cargo_out cargo_rc
    cargo_out="$("$CARGO_DIR/bin/cargo" --version 2>&1)"
    cargo_rc=$?
    echo "cargo: $cargo_out"
    if [ "$cargo_rc" -ne 0 ] || ! printf '%s\n' "$cargo_out" | grep -q '^cargo '; then
      echo "ERROR: cargo --version failed (RUSTUP_HOME=$RUSTUP_HOME, CARGO_HOME=$CARGO_HOME)"; ok=1
    elif ! printf '%s\n' "$cargo_out" | grep -q "^cargo $RUST_VERSION "; then
      echo "ERROR: bundled cargo is not the pinned $RUST_VERSION (expected cargo $RUST_VERSION; set SMOOTHSCROLL_RUST_VERSION to change the pin)"; ok=1
    fi
  else
    echo "MISSING: $CARGO_DIR/bin/cargo"; ok=1
  fi
  if [ -x "$CARGO_DIR/bin/rustc" ]; then
    local rustc_out rustc_rc
    rustc_out="$("$CARGO_DIR/bin/rustc" --version 2>&1)"
    rustc_rc=$?
    echo "rustc: $rustc_out"
    if [ "$rustc_rc" -ne 0 ] || ! printf '%s\n' "$rustc_out" | grep -q '^rustc '; then
      echo "ERROR: rustc --version failed (RUSTUP_HOME=$RUSTUP_HOME, CARGO_HOME=$CARGO_HOME)"; ok=1
    elif ! printf '%s\n' "$rustc_out" | grep -q "^rustc $RUST_VERSION "; then
      echo "ERROR: bundled rustc is not the pinned $RUST_VERSION (expected rustc $RUST_VERSION)"; ok=1
    fi
  else
    echo "MISSING: $CARGO_DIR/bin/rustc"; ok=1
  fi
  if has_win_target; then
    echo "target std: x86_64-pc-windows-gnu present"
  else
    echo "MISSING: rust-std for x86_64-pc-windows-gnu under $RUSTUP_DIR"; ok=1
  fi
  if has_components; then
    echo "rustfmt/clippy: present"
  else
    echo "NOTE: rustfmt/clippy not installed in the bundled toolchain; run scripts/setup-windows-build.sh (or use a host toolchain for fmt/clippy)"
  fi
  if mingw_complete; then
    echo "mingw gcc: $("$MINGW_GCC" --version 2>&1 | head -1)"
    echo "mingw ld : $("$MINGW_LD" --version 2>&1 | head -1)"
    echo "mingw ar : $("$MINGW_AR" --version 2>&1 | head -1)"
    echo "mingw headers/crt: present (windows.h, libmingw32.a, crt2.o, libgcc.a)"
  else
    echo "ERROR: MinGW cross toolchain is incomplete or unusable under $MINGW_DIR"
    [ -x "$MINGW_GCC" ] || echo "  MISSING: $MINGW_GCC"
    [ -x "$MINGW_LD" ] || echo "  MISSING: $MINGW_LD"
    [ -x "$MINGW_AR" ] || echo "  MISSING: $MINGW_AR"
    [ -f "$MINGW_INCLUDE" ] || echo "  MISSING: $MINGW_INCLUDE"
    [ -f "$MINGW_CRT" ] || echo "  MISSING: $MINGW_CRT"
    [ -f "$MINGW_CRTSTUB" ] || echo "  MISSING: $MINGW_CRTSTUB"
    if [ -x "$MINGW_GCC" ]; then
      echo "  gcc: $("$MINGW_GCC" --version 2>&1 | head -1)"
      echo "  gcc libgcc.a: $("$MINGW_GCC" -print-file-name=libgcc.a 2>&1 | head -1)"
    fi
    [ -x "$MINGW_LD" ] && echo "  ld : $("$MINGW_LD" --version 2>&1 | head -1)"
    [ -x "$MINGW_AR" ] && echo "  ar : $("$MINGW_AR" --version 2>&1 | head -1)"
    ok=1
  fi
  if [ -d "$ROOT/winlibs/mingw64/bin" ]; then
    echo "winlibs (optional fallback): present at $ROOT/winlibs/mingw64/bin"
  else
    echo "winlibs (optional fallback): not installed (not needed for cross builds)"
  fi
  if [ -d "$DL_DIR/debs" ] && compgen -G "$DL_DIR/debs/*.deb" >/dev/null; then
    local pin_out pin_rc
    pin_out="$(verify_debs "$DL_DIR/debs")"
    pin_rc=$?
    printf '%s\n' "$pin_out"
    if [ "$pin_rc" -ne 0 ]; then
      echo "ERROR: cached MinGW .deb files do not match scripts/toolchain.lock"
      ok=1
    fi
  else
    echo "deb pins: no cached .deb downloads to verify (a fresh bootstrap downloads and verifies them against scripts/toolchain.lock)"
  fi
  if [ "$ok" = "0" ]; then
    echo "RESULT: OK — run: source scripts/windows-env.sh"
  else
    echo "RESULT: INCOMPLETE — run scripts/setup-windows-build.sh"
  fi
  return "$ok"
}

if [ "$CHECK_ONLY" = "1" ]; then
  check_installation
  exit $?
fi

# ---------------------------------------------------------------------------
# 1. Rust toolchain: rustup + pinned Rust + x86_64-pc-windows-gnu std
# ---------------------------------------------------------------------------
install_rust() {
  local need=0
  [ -x "$CARGO_DIR/bin/cargo" ] || need=1
  [ -x "$CARGO_DIR/bin/rustc" ] || need=1
  if [ "$need" = "0" ] && ! toolchain_version_matches; then
    echo "bundled cargo/rustc do not match pinned $RUST_VERSION — reinstalling"
    need=1
  fi
  has_win_target || need=1
  if [ "$need" = "0" ]; then
    if ! has_components; then
      # Best-effort for existing installs: components need network access.
      RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/rustup" component add rustfmt clippy \
        >/dev/null 2>&1 || echo "NOTE: could not add rustfmt/clippy to the existing toolchain (offline?); fmt/clippy can use a host toolchain"
    fi
    echo "rust toolchain already installed — skipping"
    return 0
  fi
  log "installing Rust toolchain (rustup + $RUST_VERSION + x86_64-pc-windows-gnu + rustfmt/clippy)"
  mkdir -p "$ROOT" "$DL_DIR" "$RUSTUP_DIR" "$CARGO_DIR"
  # Pinned rustup-init binary (version + SHA-256 from scripts/toolchain.lock):
  # the rolling https://sh.rustup.rs bootstrap script is intentionally not used.
  local init="$DL_DIR/rustup-init"
  local url="https://static.rust-lang.org/rustup/archive/${RUSTUP_INIT_VERSION}/x86_64-unknown-linux-gnu/rustup-init"
  if [ ! -s "$init" ]; then
    curl --proto '=https' --tlsv1.2 -sSfL "$url" -o "$init" || die "downloading rustup-init failed ($url)"
  fi
  local got
  got="$(sha256sum "$init" | awk '{print $1}')"
  if [ "$got" != "$RUSTUP_INIT_SHA256" ]; then
    rm -f "$init"
    die "rustup-init sha256 mismatch: got $got, expected $RUSTUP_INIT_SHA256 (removed $init; check scripts/toolchain.lock)"
  fi
  chmod +x "$init"
  echo "rustup-init: pinned $RUSTUP_INIT_VERSION ($RUSTUP_INIT_SHA256)"
  RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" \
    "$init" -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION" \
      --component rustfmt clippy --target x86_64-pc-windows-gnu \
    || die "rustup-init failed"
  # Make sure the Windows target std is present even if a partial install existed.
  if ! has_win_target; then
    RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/rustup" target add x86_64-pc-windows-gnu \
      || die "rustup target add x86_64-pc-windows-gnu failed"
  fi
  if ! has_components; then
    RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" "$CARGO_DIR/bin/rustup" component add rustfmt clippy \
      || die "rustup component add rustfmt clippy failed"
  fi
  echo "rust installed: $("$CARGO_DIR/bin/rustc" --version)"
}

# ---------------------------------------------------------------------------
# 2. Linux-hosted MinGW-w64 cross toolchain from Ubuntu packages (no root)
# ---------------------------------------------------------------------------
install_mingw() {
  if mingw_complete; then
    echo "mingw-linux already installed — skipping"
    return 0
  fi
  if [ -x "$MINGW_GCC" ]; then
    echo "mingw-linux is incomplete or unusable — reinstalling MinGW packages"
  fi
  log "downloading Ubuntu mingw-w64 packages (apt-get download, no root)"
  command -v apt-get >/dev/null || die "apt-get not found"
  command -v dpkg-deb >/dev/null || die "dpkg-deb not found"
  mkdir -p "$DL_DIR/debs" "$MINGW_DIR"
  ( cd "$DL_DIR/debs" && apt-get download "${MINGW_PKGS[@]}" ) || die "apt-get download failed (need Ubuntu noble apt lists; see docs/research/windows-env.md)"
  if ! verify_debs "$DL_DIR/debs"; then
    if [ "${SMOOTHSCROLL_ALLOW_UNPINNED_DEBS:-0}" = "1" ]; then
      echo "WARNING: MinGW .deb downloads do not match scripts/toolchain.lock; continuing because SMOOTHSCROLL_ALLOW_UNPINNED_DEBS=1" >&2
    else
      die "MinGW .deb downloads do not match scripts/toolchain.lock (has the Ubuntu archive updated?). Review the new packages and update scripts/toolchain.lock, or set SMOOTHSCROLL_ALLOW_UNPINNED_DEBS=1 for a one-off unpinned bootstrap."
    fi
  fi
  log "extracting debs into $MINGW_DIR"
  local pkg f
  for pkg in "${MINGW_PKGS[@]}"; do
    f="$DL_DIR/debs/${pkg}_${DEB_LOCK_VER[$pkg]}_${DEB_LOCK_ARCH[$pkg]}.deb"
    if [ ! -f "$f" ]; then
      # Only reachable with SMOOTHSCROLL_ALLOW_UNPINNED_DEBS=1: extract whatever
      # version apt-get downloaded for this package.
      f="$(ls -t "$DL_DIR"/debs/"${pkg}"_*.deb 2>/dev/null | head -1 || true)"
      [ -n "$f" ] || die "no downloaded .deb found for $pkg in $DL_DIR/debs"
      echo "WARNING: extracting unpinned $f" >&2
    fi
    dpkg-deb -x "$f" "$MINGW_DIR" || die "dpkg-deb -x failed for $f"
  done
  [ -x "$MINGW_GCC" ] || die "extraction finished but $MINGW_GCC is missing"
  echo "mingw gcc: $("$MINGW_GCC" --version | head -1)"
  echo "mingw ld : $("$MINGW_DIR/usr/bin/x86_64-w64-mingw32-ld" --version | head -1)"
}

# ---------------------------------------------------------------------------
# 3. Optional WinLibs Windows-native toolchain (fallback only)
# ---------------------------------------------------------------------------
install_winlibs() {
  if [ "$WITH_WINLIBS" != "1" ]; then
    return 0
  fi
  if [ -d "$ROOT/winlibs/mingw64/bin" ]; then
    echo "winlibs already installed — skipping"
    return 0
  fi
  log "downloading + verifying WinLibs (${WINLIBS_TAG})"
  mkdir -p "$DL_DIR" "$ROOT/winlibs"
  local zip="$DL_DIR/winlibs.zip"
  if [ ! -s "$zip" ]; then
    curl -L --retry 3 -C - -o "$zip" "$WINLIBS_URL" || die "WinLibs download failed"
  fi
  local sum
  sum="$(sha256sum "$zip" | awk '{print $1}')"
  [ "$sum" = "$WINLIBS_SHA256" ] || {
    rm -f "$zip"
    die "WinLibs sha256 mismatch: got $sum (removed the bad download; re-run to retry)"
  }
  unzip -q -o "$zip" -d "$ROOT/winlibs" || die "unzip WinLibs failed"
  echo "winlibs extracted to $ROOT/winlibs/mingw64 (Windows PE binaries; fallback only)"
}

# ---------------------------------------------------------------------------
# 4. Optional .cargo/config.toml with absolute paths
# ---------------------------------------------------------------------------
write_cargo_config() {
  log "writing $REPO_ROOT/.cargo/config.toml"
  mkdir -p "$REPO_ROOT/.cargo" || die "creating $REPO_ROOT/.cargo failed"
  cat > "$REPO_ROOT/.cargo/config.toml" <<EOF
# Generated by scripts/setup-windows-build.sh --write-config
# Normally NOT needed: sourcing scripts/windows-env.sh exports the same settings
# as CARGO_* environment variables. Keep this file only if you want plain
# \`cargo build --release\` to work without sourcing the env script first.
# NOTE: paths are absolute (this toolchain root); regenerate if it moves.

[build]
target = "x86_64-pc-windows-gnu"

[target.x86_64-pc-windows-gnu]
linker = "$MINGW_GCC"
ar = "$MINGW_DIR/usr/bin/x86_64-w64-mingw32-ar"
EOF
  [ $? -eq 0 ] || die "writing $REPO_ROOT/.cargo/config.toml failed"
  echo "wrote $REPO_ROOT/.cargo/config.toml (linker = $MINGW_GCC)"
}

install_rust
install_mingw
install_winlibs
if [ "$WRITE_CONFIG" = "1" ]; then
  write_cargo_config
fi
check_installation
RC=$?
echo
echo "Next steps:"
echo "  source $SCRIPT_DIR/windows-env.sh"
echo "  cargo build --release          # repo root -> target/x86_64-pc-windows-gnu/release/"
echo "  scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/<app>.exe --keep"
exit $RC
