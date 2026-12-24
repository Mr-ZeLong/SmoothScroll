#!/usr/bin/env bash
# SmoothScroll — clean disposable local research scratch under .research/.
#
# The local research workspace (.research/, gitignored) holds a mix of:
#   * needed for rebuilds/font regeneration:  .research/env/toolchain (1.8 GB),
#     .research/fonts (32 MB), .research/env/hello;
#   * disposable dev/test scratch:            .research/shots, .research/backups,
#     .research/extracted, .research/spec, .research/env/screenshots,
#     .research/env/tmp, .research/tmp;
#   * audit evidence / notes:                 .research/audit-20261224 (kept!),
#     .research/platform, .research/engine, .research/*.json.
#
# This script only ever considers the disposable allowlist below. It is a DRY
# RUN by default: it prints what would be removed and their sizes, then exits.
# Pass --yes to actually delete the allowlisted directories. It never touches
# the toolchain, fonts, audit evidence, tracked files, dist/ or target/.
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

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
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

if [ ! -d "$SCRATCH" ]; then
  echo "clean-scratch.sh: no .research directory at $SCRATCH (nothing to do)"
  exit 0
fi

found=0
declare -a EXISTING=()
for rel in "${CANDIDATES[@]}"; do
  path="$REPO_ROOT/$rel"
  # Allowlist entries are fixed literals under .research/; still verify the
  # resolved parent is inside the workspace before reporting/removing.
  parent="$(cd "$(dirname "$path")" 2>/dev/null && pwd || true)"
  case "$parent" in
    "$REPO_ROOT"/.research|"$REPO_ROOT"/.research/*) ;;
    *) echo "clean-scratch.sh: skipping '$rel' (parent outside workspace: '$parent')" >&2; continue ;;
  esac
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
  echo "Re-run with --yes to delete them. Kept on purpose: .research/env/toolchain, .research/fonts,"
  echo ".research/env/hello, .research/audit-20261224, dist/ and target/."
  exit 0
fi

echo
for rel in "${EXISTING[@]}"; do
  path="$REPO_ROOT/$rel"
  if rm -rf -- "$path"; then
    echo "removed  $rel"
  else
    echo "clean-scratch.sh: failed to remove $path" >&2
    exit 1
  fi
done
echo "clean-scratch.sh: removed $found allowlisted scratch director$( [ "$found" -eq 1 ] && echo y || echo ies)."
echo "Reminder: .research/audit-20261224 is intentionally kept (audit evidence + scripts + local probe outputs); review it before archiving."
