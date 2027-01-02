#!/usr/bin/env bash
# SmoothScroll — clean disposable local research scratch under .research/.
#
# The local research workspace (.research/, gitignored) holds a mix of:
#   * needed for rebuilds/font regeneration:  .research/env/toolchain (1.8 GB),
#     .research/fonts (32 MB), .research/env/hello, .research/engine;
#   * disposable dev/test scratch:            .research/shots, .research/backups,
#     .research/extracted, .research/spec, .research/env/screenshots,
#     .research/env/tmp, .research/tmp;
#   * kept audit evidence / release backups:  .research/audit-20261224,
#     .research/audit-20261231, .research/audit-20261231-r2,
#     .research/release-2.1.3, .research/release-2.1.4, .research/release-2.1.5, .research/release-2.1.6, .research/release-2.1.7, .research/release-2.1.8;
#   * other kept local notes/scratch:         .research/platform, .research/i18n-work,
#     .research/ops-docs-test, .research/*.json.
#
# This script only ever considers the disposable allowlist below. It is a DRY
# RUN by default: it prints what would be removed and their sizes, then exits.
# Pass --yes to actually delete the allowlisted directories. It never touches
# the toolchain, fonts, audit evidence, tracked files, dist/ or target/.
# Safety: paths are verified with physical resolution (`realpath`); if
# `.research` or any component of an allowlisted path (e.g. `.research/env`)
# is a symlink, the path is refused/skipped so a delete can never follow a
# symlink outside the repository.
#
# Usage:
#   scripts/clean-scratch.sh            # show what would be removed (dry run)
#   scripts/clean-scratch.sh --yes      # remove the allowlisted scratch dirs
#   scripts/clean-scratch.sh --help
#
# Before zipping/sharing the working directory, run `--yes` and review
# `.research/audit-20261224` manually: it is kept because it contains the audit
# evidence and scripts, but also local probe outputs/backups (OPS-18).
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
SCRATCH="$REPO_ROOT/.research"

usage() {
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"
}

APPLY=0
for arg in "$@"; do
  case "$arg" in
    --yes|-y) APPLY=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "clean-scratch.sh: unknown option: $arg (try --help)" >&2; exit 2 ;;
  esac
done

# Disposable scratch only. Toolchain, fonts, audit evidence, tracked files,
# dist/ and target/ are intentionally NOT in this list.
CANDIDATES=(
  ".research/tmp"
  ".research/backups"
  ".research/shots"
  ".research/extracted"
  ".research/spec"
  ".research/env/tmp"
  ".research/env/screenshots"
)

# Explicitly kept (never removed; listed in the retention message when present).
KEPT_DIRS=(
  ".research/env/toolchain"
  ".research/fonts"
  ".research/env/hello"
  ".research/engine"
  ".research/audit-20261224"
  ".research/audit-20261231"
  ".research/audit-20261231-r2"
  ".research/release-2.1.3"
  ".research/release-2.1.4"
  ".research/release-2.1.5"
  ".research/release-2.1.6"
  ".research/release-2.1.7"
  ".research/release-2.1.8"
  ".research/i18n-work"
  ".research/ops-docs-test"
  ".research/platform"
)

kept_dirs_message() {
  local rel out=""
  for rel in "${KEPT_DIRS[@]}"; do
    if [ -e "$REPO_ROOT/$rel" ] || [ -L "$REPO_ROOT/$rel" ]; then
      out="${out:+$out, }$rel"
    fi
  done
  printf '%s' "${out:-'(none present)'}"
}

if ! command -v realpath >/dev/null 2>&1; then
  echo "clean-scratch.sh: 'realpath' not found on PATH; refusing to delete without physical-path verification" >&2
  exit 1
fi

if [ ! -e "$SCRATCH" ] && [ ! -L "$SCRATCH" ]; then
  echo "clean-scratch.sh: no .research directory at $SCRATCH (nothing to do)"
  exit 0
fi

# Refuse a symlinked `.research` outright: every allowlisted path below it
# would resolve outside the repository. The old logical `cd`/`pwd` check
# followed such a symlink.
if [ -L "$SCRATCH" ] || [ ! -d "$SCRATCH" ]; then
  echo "clean-scratch.sh: refusing: '$SCRATCH' is a symlink or not a directory (physical: '$(realpath -m -- "$SCRATCH" 2>/dev/null || echo '?')')" >&2
  exit 1
fi
SCRATCH_PHYS="$(realpath -e -- "$SCRATCH" 2>/dev/null)" || {
  echo "clean-scratch.sh: could not resolve the physical path of '$SCRATCH'" >&2
  exit 1
}
if [ "$SCRATCH_PHYS" != "$SCRATCH" ]; then
  echo "clean-scratch.sh: refusing: '.research' resolves to '$SCRATCH_PHYS' instead of '$SCRATCH'" >&2
  exit 1
fi

# True when an allowlist entry is safe to consider: no component from
# `.research` downward is a symlink, and its physical path stays strictly
# inside the physical `.research` directory.
candidate_is_safe() {
  local rel="$1" rest cur part phys
  local -a parts=()
  cur="$SCRATCH"
  rest="${rel#.research/}"
  IFS='/' read -r -a parts <<< "$rest"
  for part in "${parts[@]}"; do
    cur="$cur/$part"
    if [ -L "$cur" ]; then
      echo "clean-scratch.sh: skipping '$rel' (symlinked component: '$cur')" >&2
      return 1
    fi
  done
  phys="$(realpath -m -- "$SCRATCH/$rest" 2>/dev/null)" || {
    echo "clean-scratch.sh: skipping '$rel' (cannot resolve physical path)" >&2
    return 1
  }
  case "$phys" in
    "$SCRATCH_PHYS"/*) ;;
    *)
      echo "clean-scratch.sh: skipping '$rel' (physical path '$phys' is outside '$SCRATCH_PHYS')" >&2
      return 1 ;;
  esac
  return 0
}

found=0
declare -a EXISTING=()
for rel in "${CANDIDATES[@]}"; do
  path="$REPO_ROOT/$rel"
  candidate_is_safe "$rel" || continue
  if [ -e "$path" ] || [ -L "$path" ]; then
    found=$((found + 1))
    EXISTING+=("$rel")
    size="$(du -sh -- "$path" 2>/dev/null | cut -f1)"
    echo "would remove  $rel  (${size:-?})"
  fi
done

if [ "$found" -eq 0 ]; then
  echo "clean-scratch.sh: nothing to remove (no allowlisted scratch directories present)"
  exit 0
fi

if [ "$APPLY" != "1" ]; then
  echo
  echo "Dry run: $found director$( [ "$found" -eq 1 ] && echo y || echo ies) listed above were NOT removed."
  echo "Re-run with --yes to delete them. Kept on purpose: $(kept_dirs_message), .research/*.json,"
  echo "tracked files, dist/ and target/."
  exit 0
fi

echo
for rel in "${EXISTING[@]}"; do
  path="$REPO_ROOT/$rel"
  # Re-verify immediately before deleting: a component could have been swapped
  # for a symlink between the scan and the delete.
  if ! candidate_is_safe "$rel"; then
    echo "clean-scratch.sh: refusing to remove '$rel': path changed since scan (symlink or containment check failed)" >&2
    exit 1
  fi
  if rm -rf -- "$path"; then
    echo "removed  $rel"
  else
    echo "clean-scratch.sh: failed to remove $path" >&2
    exit 1
  fi
done
echo "clean-scratch.sh: removed $found allowlisted scratch director$( [ "$found" -eq 1 ] && echo y || echo ies)."
echo "Reminder: .research/audit-* and .research/release-* are intentionally kept (audit evidence, scripts, local probe outputs and release backups); review them before archiving."
