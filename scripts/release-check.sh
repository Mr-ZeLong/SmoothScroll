#!/usr/bin/env bash
# SmoothScroll — local release consistency check.
#
# Usage:
#   scripts/release-check.sh [--dist <exe>] [-h|--help]
#
# Verifies the released tree is internally consistent:
#   * workspace Cargo.toml version == crate Cargo.lock versions for the four
#     workspace crates
#   * assets/windows/app.manifest <assemblyIdentity version="X.Y.Z.0"> matches
#     the workspace version (four numeric components)
#   * `dist/smoothscroll-native.exe --version` prints
#     `SmoothScroll X.Y.Z (native Rust)`
#   * the top released CHANGELOG.md heading matches the workspace version
#   * dist/smoothscroll-native.exe size and SHA-256 match the values recorded
#     in that CHANGELOG heading's section
#   * docs/evidence/platform-probe.log and pacer-gate-probe.log each end with
#     matching [PASS]/[FAIL]/[SKIP] counts, RESULT: PASS, 0 failed, 0 skipped
#
# Exit 0 only when every check passes; 1 when any check fails; 2 on usage /
# missing required inputs.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
cd "$REPO_ROOT" || exit 2

usage() {
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "${BASH_SOURCE[0]}"
}

DIST_EXE="$REPO_ROOT/dist/smoothscroll-native.exe"
while [ $# -gt 0 ]; do
  case "$1" in
    --dist)
      [ $# -ge 2 ] || { echo "release-check.sh: --dist needs a path" >&2; exit 2; }
      DIST_EXE="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "release-check.sh: unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
done

PASS=0
FAIL=0
declare -a FAILED=()

ok() { PASS=$((PASS + 1)); echo "PASS  $1"; }
bad() { FAIL=$((FAIL + 1)); FAILED+=("$1"); echo "FAIL  $1"; }

# --- versions -----------------------------------------------------------------
VERSION="$(python3 - <<'PY'
import re
from pathlib import Path
text = Path("Cargo.toml").read_text(encoding="utf-8")
section = re.search(r"(?ms)^\[workspace\.package\]\s*\n(.*?)(?=^\[|\Z)", text)
if not section:
    raise SystemExit("no [workspace.package] section")
m = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), re.M)
if not m:
    raise SystemExit("no [workspace.package] version")
print(m.group(1))
PY
)"
if [ -z "$VERSION" ]; then
  echo "release-check.sh: could not read workspace version from Cargo.toml" >&2
  exit 2
fi
echo "workspace version: $VERSION"

# Crate versions: every crate with version.workspace = true resolves to the
# workspace version; also verify Cargo.lock records that version for each of
# the four workspace packages.
if python3 - "$VERSION" <<'PY'
import re, sys
from pathlib import Path
version = sys.argv[1]
crates = ["smoothscroll-core", "smoothscroll-platform", "smoothscroll-app", "smoothscroll-probe"]
problems = []
for name in crates:
    p = Path("crates") / name / "Cargo.toml"
    if not p.is_file():
        problems.append(f"missing {p}")
        continue
    text = p.read_text(encoding="utf-8")
    section = re.search(r"(?ms)^\[package\]\s*\n(.*?)(?=^\[|\Z)", text)
    body = section.group(1) if section else text
    if re.search(r"^version\.workspace\s*=\s*true\s*$", body, re.M):
        continue
    m = re.search(r'^version\s*=\s*"([^"]+)"', body, re.M)
    if not m or m.group(1) != version:
        problems.append(f"{p}: version {m.group(1) if m else '?'} != {version}")
lock = Path("Cargo.lock")
if not lock.is_file():
    problems.append("missing Cargo.lock")
else:
    text = lock.read_text(encoding="utf-8")
    for name in crates:
        m = re.search(rf'(?ms)^name = "{re.escape(name)}"\nversion = "([^"]+)"', text)
        if not m:
            problems.append(f"Cargo.lock: no package entry for {name}")
        elif m.group(1) != version:
            problems.append(f"Cargo.lock: {name} version {m.group(1)} != {version}")
if problems:
    for item in problems:
        print("  - " + item, file=sys.stderr)
    sys.exit(1)
PY
then
  ok "workspace/crate/Cargo.lock versions == $VERSION"
else
  bad "crate/Cargo.lock version consistency"
fi

# --- manifest -----------------------------------------------------------------
MANIFEST_VER="$(python3 - "$VERSION" <<'PY'
import re, sys
from pathlib import Path
version = sys.argv[1]
core = re.split(r"[-+]", version, maxsplit=1)[0]
quad = [0, 0, 0, 0]
for i, part in enumerate(core.split(".")[:4]):
    if part.isdigit():
        quad[i] = int(part)
expected = ".".join(str(x) for x in quad)
text = Path("assets/windows/app.manifest").read_text(encoding="utf-8")
m = re.search(r"<assemblyIdentity\b[^>]*\bversion=\"([^\"]+)\"", text, re.S)
if not m:
    print("no assemblyIdentity version", file=sys.stderr)
    sys.exit(1)
if m.group(1) != expected:
    print(f"manifest version {m.group(1)} != expected {expected}", file=sys.stderr)
    sys.exit(1)
print(expected)
PY
)"
if [ -n "$MANIFEST_VER" ]; then
  ok "app.manifest identity version == $MANIFEST_VER"
else
  bad "app.manifest version matches $VERSION"
fi

# --- dist hash + size + --version --------------------------------------------
if [ ! -f "$DIST_EXE" ]; then
  bad "dist executable present ($DIST_EXE)"
else
  DIST_SIZE="$(stat -c '%s' "$DIST_EXE")"
  DIST_SHA="$(sha256sum "$DIST_EXE" | awk '{print $1}')"
  echo "dist: $DIST_EXE size=$DIST_SIZE sha256=$DIST_SHA"

  EXPECTED_VERSION_LINE="SmoothScroll $VERSION (native Rust)"
  VERSION_OUT="$("$DIST_EXE" --version 2>/dev/null | tr -d '\r' | head -1)"
  if [ "$VERSION_OUT" = "$EXPECTED_VERSION_LINE" ]; then
    ok "--version output: $VERSION_OUT"
  else
    bad "--version output '$VERSION_OUT' != '$EXPECTED_VERSION_LINE'"
  fi

  # Recorded size/hash live in the CHANGELOG section for the workspace version.
  if python3 - "$VERSION" "$DIST_SIZE" "$DIST_SHA" <<'PY'
import re, sys
from pathlib import Path
version, size, sha = sys.argv[1], int(sys.argv[2]), sys.argv[3]
text = Path("CHANGELOG.md").read_text(encoding="utf-8")
m = re.search(rf"(?ms)^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|\Z)", text)
if not m:
    print(f"CHANGELOG has no released section for {version}", file=sys.stderr)
    sys.exit(1)
section = m.group(1)
size_m = re.search(r"\*\*([0-9][0-9,]*)\s*B\*\*", section)
sha_m = re.search(r"\b([0-9a-f]{64})\b", section)
problems = []
if not size_m:
    problems.append("recorded size (**N B**) not found")
elif int(size_m.group(1).replace(",", "")) != size:
    problems.append(f"size {size} != recorded {size_m.group(1)}")
if not sha_m:
    problems.append("recorded 64-hex SHA-256 not found")
elif sha_m.group(1) != sha:
    problems.append(f"sha256 {sha} != recorded {sha_m.group(1)}")
if problems:
    for item in problems:
        print("  - " + item, file=sys.stderr)
    sys.exit(1)
PY
  then
    ok "dist size/hash match CHANGELOG $VERSION record"
  else
    bad "dist size/hash match CHANGELOG $VERSION record"
  fi
fi

# --- CHANGELOG top released heading ------------------------------------------
TOP_CHANGELOG="$(python3 - <<'PY'
import re
from pathlib import Path
text = Path("CHANGELOG.md").read_text(encoding="utf-8")
for m in re.finditer(r"(?m)^## \[([^\]]+)\]", text):
    if m.group(1) != "Unreleased":
        print(m.group(1))
        break
PY
)"
if [ "$TOP_CHANGELOG" = "$VERSION" ]; then
  ok "CHANGELOG top released heading == $VERSION"
else
  bad "CHANGELOG top released heading '$TOP_CHANGELOG' != $VERSION"
fi

# --- evidence pass counts -----------------------------------------------------
check_evidence() { # <path>
  local log="$1"
  if [ ! -f "$log" ]; then
    bad "evidence log present: $log"
    return
  fi
  if python3 - "$log" <<'PY'
import re, sys
from pathlib import Path
path = Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
passed = len(re.findall(r"(?m)^\[PASS\] ", text))
failed = len(re.findall(r"(?m)^\[FAIL\] ", text))
skipped = len(re.findall(r"(?m)^\[SKIP\] ", text))
summaries = re.findall(r"(?m)^checks: (\d+) passed, (\d+) failed, (\d+) skipped\s*$", text)
if not summaries:
    print(f"{path}: no summary line", file=sys.stderr)
    sys.exit(1)
sp, sf, ss = map(int, summaries[-1])
problems = []
if (sp, sf, ss) != (passed, failed, skipped):
    problems.append(f"summary ({sp},{sf},{ss}) != line counts ({passed},{failed},{skipped})")
if sf != 0 or failed != 0:
    problems.append(f"failed checks: summary={sf} lines={failed}")
if ss != 0 or skipped != 0:
    problems.append(f"skipped checks: summary={ss} lines={skipped}")
if sp == 0 or passed == 0:
    problems.append("no passed checks")
if "RESULT: PASS" not in text:
    problems.append("missing 'RESULT: PASS'")
if problems:
    for item in problems:
        print(f"{path}: " + item, file=sys.stderr)
    sys.exit(1)
print(f"{path}: {passed} passed, 0 failed, 0 skipped")
PY
  then
    ok "evidence pass count: $log"
  else
    bad "evidence pass count: $log"
  fi
}
check_evidence "docs/evidence/platform-probe.log"
check_evidence "docs/evidence/pacer-gate-probe.log"

echo
echo "======================================================================"
echo "release-check: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then
  echo "FAILED:"
  for item in "${FAILED[@]}"; do
    echo "  - $item"
  done
  exit 1
fi
echo "release-check: OK (version $VERSION)"
