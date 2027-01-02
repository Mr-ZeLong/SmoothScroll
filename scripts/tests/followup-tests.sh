#!/usr/bin/env bash
# Follow-up regression tests for the probe/scripts/docs/engineering fixes:
#   * script syntax (bash -n / python compile), font checker lazy fontTools
#   * build-windows --help works without a toolchain
#   * run-on-windows --tag leading '-' + --out-dir path guards + header wording
#   * clean-scratch dry-run retention message lists current kept dirs
#   * uninstall.ps1 static evidence/ownership/reparse gates (when PowerShell exists)
#   * verify.sh/release-check.sh are tracked/executable and release-check passes
#
# Safety: read-only except scratch under .research/env/tmp/followup-tests; never
# removes real config, never writes HKCU, never launches the app GUI.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO="$(cd "$HERE/../.." && pwd -P)"
S="$REPO/scripts"
WORK="$REPO/.research/env/tmp/followup-tests"
DIST="$REPO/dist/smoothscroll-native.exe"
REAL_PWSH="$(command -v pwsh || true)"
if [ -z "$REAL_PWSH" ] && [ -x "/mnt/c/Program Files/PowerShell/7/pwsh.exe" ]; then
  REAL_PWSH="/mnt/c/Program Files/PowerShell/7/pwsh.exe"
fi
PS51="/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe"

PASS=0; FAIL=0; declare -a FAILED_CASES=()
ok() { PASS=$((PASS + 1)); echo "PASS  $1"; }
bad() { FAIL=$((FAIL + 1)); FAILED_CASES+=("$1"); echo "FAIL  $1"; }

expect_out() { # <name> <want_rc> <pattern> -- cmd...
  local name="$1" want_rc="$2" pat="$3"; shift 3
  [ "$1" = "--" ] && shift
  local out rc good=1
  out="$("$@" 2>&1)"; rc=$?
  [ "$rc" = "$want_rc" ] || good=0
  if [ -n "$pat" ]; then printf '%s' "$out" | grep -qE -- "$pat" || good=0; fi
  if [ "$good" = "1" ]; then ok "$name"; else
    bad "$name (rc=$rc want=$want_rc pat='$pat')"
    printf '%s\n' "$out" | tail -6 | sed 's/^/    | /'
  fi
}

rm -rf "$WORK"; mkdir -p "$WORK"

# --- 1. static syntax ---------------------------------------------------------
echo "== 1. static syntax =="
for f in build-windows.sh check-font-coverage.py clean-scratch.sh gen-app-ico.py \
         install-path-guard.ps1 run-on-windows.sh setup-windows-build.sh \
         uninstall.ps1 win-capture.ps1 windows-env.sh verify.sh release-check.sh \
         tests/ops-regression.sh tests/followup-tests.sh; do
  case "$f" in
    *.sh) expect_out "bash -n scripts/$f" 0 '' -- bash -n "$S/$f" ;;
    *.py) expect_out "py_compile scripts/$f" 0 '' -- python3 -m py_compile "$S/$f" ;;
  esac
done

# fontTools import is lazy: --help / --self-test work without site-packages.
expect_out "check-font-coverage --self-test without site packages" 0 'self-test: PASS' -- \
  python3 -S "$S/check-font-coverage.py" --self-test
expect_out "check-font-coverage --help without site packages" 0 'usage: check-font-coverage.py' -- \
  python3 -S "$S/check-font-coverage.py" --help

# --- 2. build-windows --help works without a toolchain -----------------------
echo "== 2. build-windows --help =="
expect_out "build-windows --help without toolchain" 0 'scripts/build-windows.sh -h \| --help' -- \
  env SMOOTHSCROLL_TOOLCHAIN_ROOT="$WORK/no-such-toolchain" bash "$S/build-windows.sh" --help
expect_out "build-windows rejected selector fails before toolchain (exit 2)" 2 'not supported' -- \
  env SMOOTHSCROLL_TOOLCHAIN_ROOT="$WORK/no-such-toolchain" bash "$S/build-windows.sh" --target=x86_64-pc-windows-gnu

# --- 3. setup-windows-build active toolchain / check -------------------------
echo "== 3. setup-windows-build --check =="
if ( source "$S/windows-env.sh" >/dev/null 2>&1 ); then
  expect_out "setup-windows-build --check" 0 'RESULT: OK' -- bash "$S/setup-windows-build.sh" --check
else
  echo "SKIP  setup-windows-build --check (toolchain not installed)"
fi

# --- 4. run-on-windows guards ------------------------------------------------
echo "== 4. run-on-windows guards =="
if [ ! -f "$DIST" ]; then
  echo "SKIP  run-on-windows guards (dist exe missing)"
else
  runw_val() { PATH=/usr/bin:/bin bash "$S/run-on-windows.sh" "$DIST" "$@"; }
  expect_out "run-on-windows --tag -bad rejected" 2 "tag must not start with '-'" -- \
    runw_val --tag -bad
  expect_out "run-on-windows --help header default config wording" 0 '<deploy base>\\<name>\\config' -- \
    bash "$S/run-on-windows.sh" --help
  if [ -f /mnt/c/Windows/win.ini ]; then
    expect_out "run-on-windows --out-dir C:\\Windows refused" 2 'refusing --out-dir in a system/user directory|refusing --out-dir' -- \
      runw_val --out-dir /mnt/c/Windows/System32
  fi
  if [ -f /mnt/e/SmoothScrollRust/smoothscroll-native.exe ]; then
    expect_out "run-on-windows --seed-config under installed folder refused" 2 'refusing a --seed-config inside the installed app folder' -- \
      runw_val --deploy-dir 'E:\SmoothScrollTest' --config-dir 'E:\SmoothScrollTest\cfg' \
      --seed-config /mnt/e/SmoothScrollRust/smoothscroll-native.exe
  fi
fi

# --- 5. clean-scratch retention message --------------------------------------
echo "== 5. clean-scratch retention message =="
CS_OUT="$(bash "$S/clean-scratch.sh" --help 2>&1)"; CS_RC=$?
if [ "$CS_RC" = "0" ] && printf '%s' "$CS_OUT" | grep -q 'audit-20261231-r2' \
   && printf '%s' "$CS_OUT" | grep -q 'release-2.1.6'; then
  ok "clean-scratch --help lists current kept dirs"
else
  bad "clean-scratch --help missing current kept dirs (rc=$CS_RC)"
fi
if [ -d "$REPO/.research" ]; then
  CS_DRY="$(bash "$S/clean-scratch.sh" 2>&1)"; CS_DRY_RC=$?
  if [ "$CS_DRY_RC" = "0" ] && printf '%s' "$CS_DRY" | grep -qE 'Kept on purpose:.*audit-20261231-r2' \
     && printf '%s' "$CS_DRY" | grep -qE 'release-2\.1\.6'; then
    ok "clean-scratch dry run lists current kept dirs"
  else
    bad "clean-scratch dry run retention message missing current dirs (rc=$CS_DRY_RC)"
    printf '%s\n' "$CS_DRY" | tail -5 | sed 's/^/    | /'
  fi
fi

# --- 6. uninstall.ps1 static and behavioral checks ---------------------------
echo "== 6. uninstall.ps1 config evidence / ownership =="
UNINST="$S/uninstall.ps1"
for pat in 'settings.json carries settings_schema_version' \
           'weak evidence only' \
           '-ForceConfigDir is required' \
           'SsUninstallPathGuard' \
           'Get-SsUninstallRealPath' \
           'Refusing process/Run actions'; do
  if grep -qF -- "$pat" "$UNINST"; then ok "uninstall.ps1 contains '$pat'"; else bad "uninstall.ps1 missing '$pat'"; fi
done
if [ -n "$REAL_PWSH" ]; then
  expect_out "PS7 AST parse uninstall/guard/win-capture" 0 'PS parse OK' -- \
    "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \
    "\$files = @('$(wslpath -w "$UNINST")','$(wslpath -w "$S/install-path-guard.ps1")','$(wslpath -w "$S/win-capture.ps1")'); \$bad=0; foreach (\$f in \$files) { \$t=\$null; \$e=\$null; [void][System.Management.Automation.Language.Parser]::ParseFile(\$f,[ref]\$t,[ref]\$e); if (\$e.Count -gt 0) { \$bad++; Write-Output (\$f + ': ' + ((\$e | ForEach-Object { \$_.Message }) -join '; ')) } }; if (\$bad -gt 0) { exit 1 }; Write-Output 'PS parse OK'"
  # Config evidence: weak-only candidate (logs\smoothscroll.log + SmoothScroll\config
  # ancestry, no settings_schema_version) is refused without -ForceConfigDir.
  WEAK="$WORK/SmoothScroll/config"; mkdir -p "$WEAK/logs"
  echo log > "$WEAK/logs/smoothscroll.log"
  echo note > "$WORK/notes.txt"
  WEAK_W="$(wslpath -w "$WEAK")"
  expect_out "uninstall refuses weak-only config evidence" 1 'does not contain strong SmoothScroll config evidence' -- \
    "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$UNINST")" \
    -WhatIf -KeepConfig -KeepAutostart -RunValue SmoothScrollFollowupNone -ConfigDir "$WEAK_W"
  OKCFG="$WORK/goodcfg"; mkdir -p "$OKCFG"
  echo '{"settings_schema_version":3,"enabled":true}' > "$OKCFG/settings.json"
  expect_out "uninstall accepts settings_schema_version evidence" 0 'config check: settings.json carries settings_schema_version' -- \
    "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$UNINST")" \
    -WhatIf -KeepConfig -KeepAutostart -RunValue SmoothScrollFollowupNone -ConfigDir "$(wslpath -w "$OKCFG")"
  expect_out "uninstall non-standard exe process action needs override" 1 'Refusing process/Run actions' -- \
    "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$UNINST")" \
    -WhatIf -KeepConfig -KeepAutostart -RunValue SmoothScrollFollowupNone -ConfigDir "$(wslpath -w "$OKCFG")" \
    -ExePath "$(wslpath -w "$WORK/notes.exe")"
else
  echo "SKIP  uninstall.ps1 PowerShell behavior checks (pwsh not found)"
fi

# --- 7. release-check / verify presence --------------------------------------
echo "== 7. release-check / verify =="
if [ -x "$S/verify.sh" ] && [ -x "$S/release-check.sh" ]; then
  ok "verify.sh and release-check.sh present and executable"
else
  bad "verify.sh/release-check.sh missing or not executable"
fi
expect_out "release-check passes" 0 'release-check: OK' -- bash "$S/release-check.sh"

echo
echo "======================================================================"
echo "followup-tests: $PASS passed, $FAIL failed"
if [ "$FAIL" -ne 0 ]; then
  echo "FAILED:"
  for c in "${FAILED_CASES[@]}"; do echo "  - $c"; done
  exit 1
fi
echo "ALL FOLLOWUP TESTS PASSED"
