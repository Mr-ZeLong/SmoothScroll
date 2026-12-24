#!/usr/bin/env bash
# SmoothScroll — install the self-contained Windows cross-build toolchain.
#
# No sudo, no admin, nothing in $HOME required: everything goes into one root dir
# (default: <repo>/.research/env/toolchain; override SMOOTHSCROLL_TOOLCHAIN_ROOT).
#
# What gets installed:
#   1. rustup + pinned Rust (rustc/cargo 1.100.1, override with
#      SMOOTHSCROLL_RUST_VERSION) with the x86_64-pc-windows-gnu standard
#      library + rustfmt/clippy, via https://sh.rustup.rs -> <root>/{rustup,cargo}
#   2. Linux-hosted MinGW-w64 cross toolchain from Ubuntu 24.04 (noble) packages,
#      downloaded with `apt-get download` (no root) and unpacked with dpkg-deb -x:
#        gcc-mingw-w64-x86-64-posix  (GCC 13.2, C linker driver)
#        binutils-mingw-w64-x86-64   (ld/dlltool/ar 2.41)
#        mingw-w64-x86-64-dev        (headers, CRT objects, system import libs)
#        gcc-mingw-w64-x86-64-posix-runtime, gcc-mingw-w64-base, mingw-w64-common
#      -> <root>/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix
#      This is the linker rustc invokes; it is an ELF binary, so it consumes Linux
#      paths natively (the Windows WinLibs gcc cannot do that from WSL).
#   3. Optional: WinLibs GCC 14.2 UCRT (Windows-native, kept as a fallback only) when
#      SMOOTHSCROLL_WITH_WINLIBS=1. Not needed for cross builds.
#
# Usage:
#   scripts/setup-windows-build.sh [--check] [--write-config] [--with-winlibs]
#
#   --check         only verify the existing installation (fast, no downloads)
#   --write-config  also write <repo>/.cargo/config.toml with absolute linker paths
#                   (optional: sourcing scripts/windows-env.sh already exports the
#                   same settings as CARGO_* env vars and needs no config file)
#   --with-winlibs  also download + verify + extract WinLibs (247 MB zip, ~860 MB)
#
# Idempotent: already-installed pieces are skipped.
# Requires: curl, unzip, dpkg-deb, and `apt-get download` working for Ubuntu noble
# (the image ships with usable apt lists; no root needed for `apt-get download`).
# Downloads go to <root>/downloads/.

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
    -h|--help) sed -n '2,35p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "setup-windows-build.sh: unknown option: $arg" >&2; exit 2 ;;
  esac
done

ROOT="${ROOT%/}"
RUSTUP_DIR="$ROOT/rustup"
CARGO_DIR="$ROOT/cargo"
MINGW_DIR="$ROOT/mingw-linux"
MINGW_GCC="$MINGW_DIR/usr/bin/x86_64-w64-mingw32-gcc-posix"
DL_DIR="$ROOT/downloads"

# True when an installed Linux-hosted toolchain has the Windows GNU std.
has_win_target() {
  local d
  for d in "$RUSTUP_DIR"/toolchains/*-x86_64-unknown-linux-gnu; do
    [ -d "$d/lib/rustlib/x86_64-pc-windows-gnu" ] && return 0
  done
  return 1
}

# $CARGO_DIR/bin/{rustfmt,cargo-clippy} are rustup proxy symlinks created by
# rustup-init, so `-x` is true even when the components are not installed.
# Check the real toolchain binaries added by the rustfmt/clippy components.
has_components() {
  compgen -G "$RUSTUP_DIR/toolchains/*/bin/rustfmt" >/dev/null &&
    compgen -G "$RUSTUP_DIR/toolchains/*/bin/cargo-clippy" >/dev/null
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

log() { printf '\n== %s ==\n' "$*"; }
die() { echo "setup-windows-build.sh: $*" >&2; exit 1; }

# ---------------------------------------------------------------------------
# Checking helpers
# ---------------------------------------------------------------------------
check_installation() {
  local ok=0
  log "toolchain check ($ROOT)"
  if [ -x "$CARGO_DIR/bin/cargo" ]; then
    echo "cargo: $("$CARGO_DIR/bin/cargo" --version 2>&1)"
  else
    echo "MISSING: $CARGO_DIR/bin/cargo"; ok=1
  fi
  if [ -x "$CARGO_DIR/bin/rustc" ]; then
    echo "rustc: $("$CARGO_DIR/bin/rustc" --version 2>&1)"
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
  if [ -x "$MINGW_GCC" ]; then
    echo "mingw gcc: $("$MINGW_GCC" --version 2>&1 | head -1)"
    echo "mingw ld : $("$MINGW_DIR/usr/bin/x86_64-w64-mingw32-ld" --version 2>&1 | head -1)"
  else
    echo "MISSING: $MINGW_GCC"; ok=1
  fi
  if [ -d "$ROOT/winlibs/mingw64/bin" ]; then
    echo "winlibs (optional fallback): present at $ROOT/winlibs/mingw64/bin"
  else
    echo "winlibs (optional fallback): not installed (not needed for cross builds)"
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
  local init="$DL_DIR/rustup-init.sh"
  if [ ! -s "$init" ]; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$init" || die "downloading rustup-init.sh failed"
  fi
  RUSTUP_HOME="$RUSTUP_DIR" CARGO_HOME="$CARGO_DIR" \
    sh "$init" -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION" \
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
  if [ -x "$MINGW_GCC" ]; then
    echo "mingw-linux already installed — skipping"
    return 0
  fi
  log "downloading Ubuntu mingw-w64 packages (apt-get download, no root)"
  command -v apt-get >/dev/null || die "apt-get not found"
  command -v dpkg-deb >/dev/null || die "dpkg-deb not found"
  mkdir -p "$DL_DIR/debs" "$MINGW_DIR"
  ( cd "$DL_DIR/debs" && apt-get download "${MINGW_PKGS[@]}" ) || die "apt-get download failed (need Ubuntu noble apt lists; see docs/research/windows-env.md)"
  log "extracting debs into $MINGW_DIR"
  local f
  for f in "$DL_DIR"/debs/*.deb; do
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
  [ "$sum" = "$WINLIBS_SHA256" ] || die "WinLibs sha256 mismatch: got $sum"
  unzip -q -o "$zip" -d "$ROOT/winlibs" || die "unzip WinLibs failed"
  echo "winlibs extracted to $ROOT/winlibs/mingw64 (Windows PE binaries; fallback only)"
}

# ---------------------------------------------------------------------------
# 4. Optional .cargo/config.toml with absolute paths
# ---------------------------------------------------------------------------
write_cargo_config() {
  log "writing $REPO_ROOT/.cargo/config.toml"
  mkdir -p "$REPO_ROOT/.cargo"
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
