#!/usr/bin/env bash
# Tracked regression tests for the 2026-12-31 r2 ops/doc fixes (copied from
# the local audit harness; read-only sources):
#   OPS-1 uninstall Run-value ownership; OPS-2 deploy prod/system/user guards;
#   OPS-3 uninstall -Yes + PS 5.1 non-interactive guidance; OPS-4 run-on-windows
#   --version/--help early-exit success; OPS-9 build-windows --help + PE version
#   check; OPS-6 NATIVE_REWRITE §9 / windows-env §9 doc updates.
#
# Also covers the follow-up hardening of those scripts (evidence/reparse/ownership
# gates, out-dir/tag/seed guards; see followup-tests.sh for the Linux-only checks).
#
# Safety: no HKCU writes; no real uninstall (scratch-only backups, -KeepAutostart
# with a nonexistent Run value, or -WhatIf previews); no GUI launch; deploy only
# into this test's scratch under .research/env/tmp/ops-regression (Windows query
# runs are --version/--help only and exit immediately); build-windows uses a fake
# cargo + sandbox repo and never touches the real target/ or dist/.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO="$(cd "$HERE/../.." && pwd -P)"
S="$REPO/scripts"
WORK="$REPO/.research/env/tmp/ops-regression"
REAL_PWSH="$(command -v pwsh || true)"
if [ -z "$REAL_PWSH" ] && [ -x "/mnt/c/Program Files/PowerShell/7/pwsh.exe" ]; then
  REAL_PWSH="/mnt/c/Program Files/PowerShell/7/pwsh.exe"
fi
PS51="/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe"
DIST="$REPO/dist/smoothscroll-native.exe"

PASS=0; FAIL=0; declare -a FAILED_CASES=()
ok() { PASS=$((PASS + 1)); echo "PASS  $1"; }
bad() { FAIL=$((FAIL + 1)); FAILED_CASES+=("$1"); echo "FAIL  $1"; }

expect_out() { # <name> <want_rc> <pat1> [pat2] -- cmd...
  local name="$1" want_rc="$2" pat1="$3" pat2="$4"; shift 4
  local out rc good=1
  out="$("$@" 2>&1)"; rc=$?
  [ "$rc" = "$want_rc" ] || good=0
  if [ -n "$pat1" ]; then printf '%s' "$out" | grep -qE -- "$pat1" || good=0; fi
  if [ -n "$pat2" ]; then printf '%s' "$out" | grep -qE -- "$pat2" || good=0; fi
  if [ "$good" = "1" ]; then ok "$name"; else
    bad "$name (rc=$rc want=$want_rc pats='$pat1'/'$pat2')"
    printf '%s\n' "$out" | tail -6 | sed 's/^/    | /'
  fi
}

if [ -z "$REAL_PWSH" ]; then echo "FATAL: pwsh not found"; exit 2; fi
[ -f "$DIST" ] || { echo "FATAL: dist exe missing: $DIST"; exit 2; }
rm -rf "$WORK"; mkdir -p "$WORK"
# run-on-windows.sh invokes `pwsh` by name; expose a found pwsh.exe as `pwsh`
# on PATH for the query tests when the host PATH does not provide it.
if ! command -v pwsh >/dev/null 2>&1 && [ -n "$REAL_PWSH" ]; then
  mkdir -p "$WORK/bin"
  ln -sf "$REAL_PWSH" "$WORK/bin/pwsh"
  export PATH="$WORK/bin:$PATH"
fi
TITLE="== ops r2 regression (task-13) =="; echo "$TITLE"

# ===========================================================================
echo; echo "== 1. static checks =="
for f in build-windows.sh run-on-windows.sh; do
  expect_out "bash -n scripts/$f" 0 '' '' bash -n "$S/$f"
done
cat > "$WORK/parse-ps.ps1" <<'PS'
param([string[]]$Files)
$bad = 0
foreach ($f in $Files) {
    $t = $null; $e = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$t, [ref]$e)
    if ($e.Count -gt 0) { $bad++; Write-Output ("PARSE ERROR " + $f + ": " + (($e | ForEach-Object { $_.Message }) -join '; ')) }
}
if ($bad -gt 0) { exit 1 }
Write-Output 'PS parse OK'
PS
expect_out "PS7 AST parse: uninstall/guard" 0 'PS parse OK' '' \
  "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$WORK/parse-ps.ps1")" \
  "$(wslpath -w "$S/uninstall.ps1")" "$(wslpath -w "$S/install-path-guard.ps1")"
if [ -x "$PS51" ]; then
  expect_out "PS5.1 AST parse: uninstall/guard" 0 'PS parse OK' '' \
    "$PS51" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$WORK/parse-ps.ps1")" \
    "$(wslpath -w "$S/uninstall.ps1")" "$(wslpath -w "$S/install-path-guard.ps1")"
fi

# ===========================================================================
echo; echo "== 2. uninstall.ps1 Run-value ownership (OPS-1; read-only -WhatIf) =="
U="$WORK/uninst"; mkdir -p "$U/good/logs" "$U/fake"
echo '{"settings_schema_version":3,"enabled":true}' > "$U/good/settings.json"
echo log > "$U/good/logs/smoothscroll.log"
echo fake > "$U/fake/smoothscroll-native.exe"
UNINST_W="$(wslpath -w "$S/uninstall.ps1")"; UW="$(wslpath -w "$U")"
run_un() { "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$UNINST_W" "$@"; }
REAL_RUN_RAW="$("$REAL_PWSH" -NoProfile -NonInteractive -Command "(Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'SmoothScroll' -ErrorAction SilentlyContinue).SmoothScroll" 2>/dev/null | tr -d '\r\n')"
if [ -n "$REAL_RUN_RAW" ]; then
  OUT="$(run_un -WhatIf -ConfigDir "$UW\\good" -ExePath "$UW\\fake\\smoothscroll-native.exe" 2>&1)"; RC=$?
  if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -q "run value  : points to" \
     && printf '%s' "$OUT" | grep -q "autostart  : kept (Run value 'SmoothScroll' points to" \
     && ! printf '%s' "$OUT" | grep -q "Remove autostart entry"; then
    ok "ownership: explicit scratch -ExePath keeps the installed Run value (no remove preview)"
  else
    bad "ownership: explicit scratch -ExePath still previews Run removal (rc=$RC)"; printf '%s\n' "$OUT" | grep -E 'run value|autostart|Remove autostart' | sed 's/^/    | /'
  fi
  OUT="$(run_un -WhatIf -ConfigDir "$UW\\good" -ExePath "$UW\\fake\\smoothscroll-native.exe" -ForceRunValue 2>&1)"; RC=$?
  if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -q "Remove autostart entry"; then
    ok "ownership: -ForceRunValue still allows removing the mismatched Run value"
  else
    bad "ownership: -ForceRunValue did not preview Run removal (rc=$RC)"; printf '%s\n' "$OUT" | grep -E 'autostart|Remove autostart|override' | sed 's/^/    | /'
  fi
  OUT="$(run_un -WhatIf -ConfigDir "$UW\\good" 2>&1)"; RC=$?
  if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -q "Remove autostart entry" && ! printf '%s' "$OUT" | grep -q "run value  : points to"; then
    ok "ownership: Run-derived target (no -ExePath) still removes the matching Run value"
  else
    bad "ownership: Run-derived target no longer previews Run removal (rc=$RC)"; printf '%s\n' "$OUT" | grep -E 'exe  |run value|autostart|Remove autostart' | sed 's/^/    | /'
  fi
else
  echo "SKIP  ownership: no HKCU Run\\SmoothScroll value on this machine"
fi

# ===========================================================================
echo; echo "== 3. uninstall.ps1 -Yes + PowerShell 5.1 non-interactive (OPS-3) =="
mkcfg() { # <dir> [extra file]
  rm -rf "$1"; mkdir -p "$1/logs"
  echo '{"settings_schema_version":3,"start_with_os":false}' > "$1/settings.json"
  echo log > "$1/logs/smoothscroll.log"
}
run_yes_real() { # <shell: pwsh|ps51> <name>
  local shell="$1" name="$2" cfg="$U/$2" bck="$U/backup-$2"
  mkcfg "$cfg"; rm -rf "$bck"; mkdir -p "$bck"
  local win_cfg win_bck
  win_cfg="$(wslpath -w "$cfg")"; win_bck="$(wslpath -w "$bck")"
  if [ "$shell" = "pwsh" ]; then
    "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$UNINST_W" -Yes \
      -KeepAutostart -RunValue SmoothScrollAuditNone -ConfigDir "$win_cfg" -BackupRoot "$win_bck" \
      -ExePath "$UW\\fake\\smoothscroll-native.exe" 2>&1; echo "RC=$?"
  else
    "$PS51" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$UNINST_W" -Yes \
      -KeepAutostart -RunValue SmoothScrollAuditNone -ConfigDir "$win_cfg" -BackupRoot "$win_bck" \
      -ExePath "$UW\\fake\\smoothscroll-native.exe" 2>&1; echo "RC=$?"
  fi
}
for shell in pwsh ps51; do
  [ "$shell" = "ps51" ] && { [ -x "$PS51" ] || continue; }
  OUT="$(run_yes_real "$shell" "yes-$shell")"; RC="$(printf '%s\n' "$OUT" | sed -n 's/^RC=\([0-9]*\)$/\1/p' | tail -1)"
  if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -q "config     : removed" \
     && printf '%s' "$OUT" | grep -q "backup     : verified" \
     && [ ! -e "$U/yes-$shell" ] && [ "$(find "$U/backup-yes-$shell" -type f 2>/dev/null | wc -l)" = "2" ]; then
    ok "-Yes: non-interactive backup+remove works on $shell"
  else
    bad "-Yes: non-interactive run failed on $shell (rc=$RC)"; printf '%s\n' "$OUT" | tail -6 | sed 's/^/    | /'
  fi
done
# -Yes with -WhatIf must only preview (no removal).
mkcfg "$U/yes-whatif"
WHATIF_OUT="$(run_un -Yes -WhatIf -KeepAutostart -RunValue SmoothScrollAuditNone -ConfigDir "$UW\\yes-whatif" -ExePath "$UW\\fake\\smoothscroll-native.exe" 2>&1)"
if printf '%s' "$WHATIF_OUT" | grep -q "would back up"; then
  if [ -d "$U/yes-whatif" ]; then ok "-Yes -WhatIf previews only (config kept)"; else bad "-Yes -WhatIf removed the config"; fi
else
  bad "-Yes -WhatIf did not preview"
  printf '%s\n' "$WHATIF_OUT" | tail -4 | sed 's/^/    | /'
fi
if [ -x "$PS51" ]; then
  # Documented PS 5.1 limitation: -File cannot bind -Confirm:$false (it is a string).
  mkcfg "$U/confirm51"
  OUT="$("$PS51" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$UNINST_W" -Confirm:'$false' -KeepAutostart -RunValue SmoothScrollAuditNone -ConfigDir "$UW\\confirm51" -ExePath "$UW\\fake\\smoothscroll-native.exe" 2>&1)"; RC=$?
  if [ "$RC" = "1" ] && printf '%s' "$OUT" | tr -d '\r' | grep -aqi "CannotConvertArgument\|Confirm\|SwitchParameter"; then
    ok "PS5.1 -File -Confirm:\$false fails by binding (README now points to -Yes/-Command)"
  else
    bad "PS5.1 -File -Confirm:\$false unexpected behavior (rc=$RC)"; printf '%s' "$OUT" | tr -d '\r' | tail -4 | sed 's/^/    | /'
  fi
  # ... and the README-documented 5.1 fallback works: -Command "& script -Confirm:$false".
  mkcfg "$U/confirm51cmd"; rm -rf "$U/backup-confirm51cmd"; mkdir -p "$U/backup-confirm51cmd"
  CMD="& '$UNINST_W' -Confirm:\$false -KeepAutostart -RunValue SmoothScrollAuditNone -ConfigDir '$(wslpath -w "$U/confirm51cmd")' -BackupRoot '$(wslpath -w "$U/backup-confirm51cmd")' -ExePath '$UW\\fake\\smoothscroll-native.exe'"
  OUT="$("$PS51" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$CMD" 2>&1)"; RC=$?
  if [ "$RC" = "0" ] && printf '%s' "$OUT" | tr -d '\r' | grep -q "config     : removed" && [ ! -e "$U/confirm51cmd" ]; then
    ok "PS5.1 README fallback (-Command with -Confirm:\$false) removes scratch config"
  else
    bad "PS5.1 README fallback failed (rc=$RC)"; printf '%s' "$OUT" | tr -d '\r' | tail -5 | sed 's/^/    | /'
  fi
fi

# ===========================================================================
echo; echo "== 4. run-on-windows.sh deploy/config guards (OPS-2) =="
# Validation-only: PATH without pwsh => rc=2 for refusals; rc=1 ("pwsh not found")
# proves a target passed validation. No Windows writes happen on either path.
runw_val() { PATH=/usr/bin:/bin bash "$S/run-on-windows.sh" "$DIST" "$@"; }
expect_out "guard: --deploy-dir C:\\Windows\\System32 refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\Windows\System32'
expect_out "guard: --deploy-dir C:\\ProgramData refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\ProgramData'
expect_out "guard: --deploy-dir Documents refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\Users\logilong\Documents'
expect_out "guard: --deploy-dir user profile root refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\Users\logilong'
expect_out "guard: --deploy-dir Program Files refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\Program Files\SmoothScroll\deploy'
expect_out "guard: --deploy-dir Public refused" 2 'refusing to deploy into a system/user directory' '' \
  runw_val --deploy-dir 'C:\Users\Public'
expect_out "guard: --deploy-dir prod app-data parent + --name config refused" 2 'production app-data/config directory' '' \
  runw_val --deploy-dir 'C:\Users\logilong\AppData\Roaming\SmoothScroll\SmoothScroll' --name config \
    --config-dir 'C:\Users\logilong\AppData\Local\Temp\sscfg'
expect_out "guard: --config-dir C:\\Windows\\System32 refused" 2 'in a system/user directory' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' --config-dir 'C:\Windows\System32'
expect_out "guard: --config-dir Documents refused" 2 'in a system/user directory' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' --config-dir 'C:\Users\logilong\Documents\cfg'
expect_out "guard: --allow-external-config-dir does NOT bypass Documents" 2 'in a system/user directory' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' --allow-external-config-dir --config-dir 'C:\Users\logilong\Documents\cfg'
expect_out "guard: app-args --config-dir C:\\Windows\\System32 refused" 2 'in a system/user directory' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' -- --config-dir 'C:\Windows\System32' --show-settings
expect_out "guard: app-args Documents refused even with --allow-external-config-dir" 2 'in a system/user directory' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' --allow-external-config-dir -- --config-dir 'C:\Users\logilong\Documents\cfg' --show-settings
if [ -f /mnt/c/Windows/win.ini ]; then
  expect_out "guard: --seed-config in C:\\Windows refused" 2 'refusing a --seed-config in a system/user directory' '' \
    runw_val --deploy-dir 'E:\SmoothScrollTest' --seed-config /mnt/c/Windows/win.ini --config-dir 'E:\SmoothScrollTest\cfg'
fi
# Allowed targets reach the pwsh gate (rc=1, "pwsh ... not found").
expect_out "guard: %TEMP% deploy scratch still allowed (reaches pwsh gate)" 1 'pwsh.*not found' '' \
  runw_val --deploy-dir 'C:\Users\logilong\AppData\Local\Temp\ss-r2-scratch' --no-capture
expect_out "guard: external D:\\ config still allowed with --allow-external-config-dir" 1 'pwsh.*not found' '' \
  runw_val --deploy-dir 'E:\SmoothScrollTest' --allow-external-config-dir -- --config-dir 'D:\external\config' --show-settings
# Windows guard unit cases (assertions only; no writes).
GS="$WORK/guard"; mkdir -p "$GS"; GSW="$(wslpath -w "$GS")"
GUARD_W="$(wslpath -w "$S/install-path-guard.ps1")"
cat > "$WORK/guard-r2.ps1" <<EOF
. '$GUARD_W'
\$fail = 0
function Acc([string]\$n, [scriptblock]\$b) { try { & \$b; Write-Output ("OK accept " + \$n) } catch { \$script:fail++; Write-Output ("BAD accept " + \$n + " :: " + \$_.Exception.Message) } }
function Ref([string]\$n, [string]\$pat, [scriptblock]\$b) {
  try { & \$b; \$script:fail++; Write-Output ("BAD refuse " + \$n + " (accepted)") }
  catch { if (\$_.Exception.Message -notmatch \$pat) { \$script:fail++; Write-Output ("BAD refuse " + \$n + " :: " + \$_.Exception.Message) } else { Write-Output ("OK refuse " + \$n) } }
}
\$base = '$GSW\\deploy'
\$exe = \$base + '\\app\\smoothscroll-native.exe'
\$cfg = \$base + '\\app\\config'
Acc 'valid scratch' { Assert-SsInstallPaths -DeployBase \$base -DeployExe \$exe -ConfigDir \$cfg }
Acc 'temp deploy allowed' { Assert-SsInstallPaths -DeployBase 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-scratch' -DeployExe 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-scratch\\a\\smoothscroll-native.exe' -ConfigDir 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-scratch\\a\\config' }
Acc 'temp external config allowed' { Assert-SsInstallPaths -AllowExternal -DeployBase \$base -DeployExe \$exe -ConfigDir 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-cfg' }
Ref 'prod app-data base' 'production data/config directory' { Assert-SsInstallPaths -DeployBase 'C:\\Users\\logilong\\AppData\\Roaming\\SmoothScroll\\SmoothScroll' -DeployExe 'C:\\Users\\logilong\\AppData\\Roaming\\SmoothScroll\\SmoothScroll\\config\\smoothscroll-native.exe' -ConfigDir 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-cfg' -AllowExternal }
Ref 'prod app-data deploy dir' 'production data/config directory' { Assert-SsInstallPaths -DeployBase 'C:\\Users\\logilong\\AppData\\Roaming\\SmoothScroll\\SmoothScroll' -DeployExe 'C:\\Users\\logilong\\AppData\\Roaming\\SmoothScroll\\SmoothScroll\\x\\smoothscroll-native.exe' -ConfigDir 'C:\\Users\\logilong\\AppData\\Local\\Temp\\ss-r2-cfg' -AllowExternal }
Ref 'prod data sibling config' 'production config directory' { Assert-SsInstallPaths -AllowExternal -DeployBase \$base -DeployExe \$exe -ConfigDir 'C:\\Users\\logilong\\AppData\\Roaming\\SmoothScroll\\SmoothScroll\\cfg' }
Ref 'windows base' 'system/user directory' { Assert-SsInstallPaths -DeployBase 'C:\\Windows\\System32' -DeployExe 'C:\\Windows\\System32\\ss\\a.exe' -ConfigDir 'C:\\Windows\\System32\\ss\\cfg' }
Ref 'programdata base' 'system/user directory' { Assert-SsInstallPaths -DeployBase 'C:\\ProgramData\\ss' -DeployExe 'C:\\ProgramData\\ss\\a\\a.exe' -ConfigDir 'C:\\ProgramData\\ss\\a\\cfg' }
Ref 'documents config' 'system/user directory' { Assert-SsInstallPaths -AllowExternal -DeployBase \$base -DeployExe \$exe -ConfigDir 'C:\\Users\\logilong\\Documents\\cfg' }
Ref 'documents base' 'system/user directory' { Assert-SsInstallPaths -DeployBase 'C:\\Users\\logilong\\Documents\\ss' -DeployExe 'C:\\Users\\logilong\\Documents\\ss\\a\\a.exe' -ConfigDir 'C:\\Users\\logilong\\Documents\\ss\\a\\cfg' }
Ref 'roaming config' 'system/user directory' { Assert-SsInstallPaths -AllowExternal -DeployBase \$base -DeployExe \$exe -ConfigDir 'C:\\Users\\logilong\\AppData\\Roaming\\OtherApp' }
Ref 'profile root base' 'system/user directory' { Assert-SsInstallPaths -DeployBase 'C:\\Users\\logilong' -DeployExe 'C:\\Users\\logilong\\a\\a.exe' -ConfigDir 'C:\\Users\\logilong\\a\\cfg' }
Ref 'seed in C:\\Windows' 'system/user directory' { Assert-SsInstallPaths -DeployBase \$base -DeployExe \$exe -ConfigDir \$cfg -Seed 'C:\\Windows\\win.ini' }
if (\$fail -gt 0) { exit 1 }
EOF
expect_out "path guard r2: 15 cases (prod/system/user refuse; scratch+temp accept)" 0 'OK refuse seed in C:\\Windows' 'OK accept temp external config allowed' \
  "$REAL_PWSH" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$WORK/guard-r2.ps1")"
if [ -x "$PS51" ]; then
  expect_out "path guard r2 PS5.1: same 15 cases" 0 'OK refuse profile root base' 'OK accept valid scratch' \
    "$PS51" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w "$WORK/guard-r2.ps1")"
fi

# ===========================================================================
echo; echo "== 5. run-on-windows --version/--help early exit (OPS-4; sandbox, real pwsh) =="
QR="$WORK/query-repo"; mkdir -p "$QR/scripts" "$QR/.research/env/tmp"
cp "$S/run-on-windows.sh" "$S/install-path-guard.ps1" "$S/win-capture.ps1" "$QR/scripts/"
WIN_QR="$(wslpath -w "$QR")"
QV_OUT="$(bash "$QR/scripts/run-on-windows.sh" "$DIST" --deploy-dir "$WIN_QR\\deploy" --name qv -- --version 2>&1)"; QV_RC=$?
if [ "$QV_RC" = "0" ] && printf '%s' "$QV_OUT" | grep -q '^status=exited_ok code=0' \
   && printf '%s' "$QV_OUT" | grep -Eq 'SmoothScroll [0-9]+\.[0-9]+\.[0-9]+ \(native Rust\)' \
   && printf '%s' "$QV_OUT" | grep -q '^query_exit=0' \
   && ! printf '%s' "$QV_OUT" | grep -q 'expected fresh screenshot missing'; then
  ok "runw query: -- --version exits 0, prints app version, skips capture/stop"
else
  bad "runw query: -- --version failed (rc=$QV_RC)"; printf '%s\n' "$QV_OUT" | tail -8 | sed 's/^/    | /'
fi
QH_OUT="$(bash "$QR/scripts/run-on-windows.sh" "$DIST" --deploy-dir "$WIN_QR\\deploy" --name qh -- --help 2>&1)"; QH_RC=$?
if [ "$QH_RC" = "0" ] && printf '%s' "$QH_OUT" | grep -q '^status=exited_ok code=0' \
   && printf '%s' "$QH_OUT" | grep -q '^Usage: SmoothScroll \[options\]' \
   && printf '%s' "$QH_OUT" | grep -q '^query_exit=0'; then
  ok "runw query: -- --help exits 0 and prints usage"
else
  bad "runw query: -- --help failed (rc=$QH_RC)"; printf '%s\n' "$QH_OUT" | tail -8 | sed 's/^/    | /'
fi
# no lingering sandbox process
if [ "$("$REAL_PWSH" -NoProfile -NonInteractive -Command "@(Get-CimInstance Win32_Process -Filter \"Name='smoothscroll-native.exe'\" | Where-Object { \$_.ExecutablePath -like '*ops-regression*' -or \$_.ExecutablePath -like '*query-repo*' }).Count" 2>/dev/null | tr -d '\r\n')" = "0" ]; then
  ok "runw query: no sandbox smoothscroll-native process left running"
else
  bad "runw query: sandbox process still running after query"
fi
rm -rf "$WORK/query-repo/deploy"

# ===========================================================================
echo; echo "== 6. build-windows.sh -h/--help + PE version check (OPS-9; fake cargo) =="
BW="$WORK/bw"; mkdir -p "$BW/scripts" "$BW/tc/cargo/bin" "$BW/tc/mingw-linux/usr/bin" "$BW/target/x86_64-pc-windows-gnu/release" "$BW/dist"
cp "$S/build-windows.sh" "$S/windows-env.sh" "$BW/scripts/"; cp "$REPO/Cargo.toml" "$BW/Cargo.toml"
cat > "$BW/tc/cargo/bin/cargo" <<EOF
#!/usr/bin/env bash
echo "FAKE-CARGO \$*"
mkdir -p "$BW/target/x86_64-pc-windows-gnu/release"
cp "\${FAKE_APP_SRC:-$DIST}" "$BW/target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"
exit 0
EOF
chmod +x "$BW/tc/cargo/bin/cargo"; printf '#!/bin/sh\n' > "$BW/tc/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix"; chmod +x "$BW/tc/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix"
SENT="$BW/target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"; echo sentinel > "$SENT"
OUT="$(SMOOTHSCROLL_TOOLCHAIN_ROOT="$BW/tc" bash "$BW/scripts/build-windows.sh" --help 2>&1)"; RC=$?
if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -q 'scripts/build-windows.sh -h | --help' \
   && [ -f "$SENT" ] && [ "$(cat "$SENT")" = "sentinel" ] && ! printf '%s' "$OUT" | grep -q 'FAKE-CARGO'; then
  ok "build-windows: --help exits 0, prints usage, keeps target artifact, does not call cargo"
else
  bad "build-windows: --help behavior wrong (rc=$RC, artifact=$(cat "$SENT" 2>/dev/null))"; printf '%s\n' "$OUT" | tail -5 | sed 's/^/    | /'
fi
OUT="$(SMOOTHSCROLL_TOOLCHAIN_ROOT="$BW/tc" bash "$BW/scripts/build-windows.sh" --offline 2>&1)"; RC=$?
if [ "$RC" = "0" ] && printf '%s' "$OUT" | grep -Eq 'sha256: [0-9a-f]{64}' && [ -f "$BW/dist/smoothscroll-native.exe" ]; then
  ok "build-windows: normal sandbox build passes PE+version checks and copies dist"
else
  bad "build-windows: sandbox build failed (rc=$RC)"; printf '%s\n' "$OUT" | tail -5 | sed 's/^/    | /'
fi
if [ -f "$REPO/.research/release-2.1.3/installed-before-2.1.3.exe" ]; then
  rm -f "$BW/dist/smoothscroll-native.exe"
  OUT="$(FAKE_APP_SRC="$REPO/.research/release-2.1.3/installed-before-2.1.3.exe" SMOOTHSCROLL_TOOLCHAIN_ROOT="$BW/tc" bash "$BW/scripts/build-windows.sh" --offline 2>&1)"; RC=$?
  if [ "$RC" = "1" ] && printf '%s' "$OUT" | grep -q 'missing PE resources:.*VERSIONINFO version' && [ ! -e "$BW/dist/smoothscroll-native.exe" ]; then
    ok "build-windows: stale v2.1.2 exe rejected by PE version check (dist not updated)"
  else
    bad "build-windows: stale exe not rejected as expected (rc=$RC)"; printf '%s\n' "$OUT" | tail -4 | sed 's/^/    | /'
  fi
fi
rm -rf "$BW/target" "$BW/dist"

# ===========================================================================
echo; echo "== 7. docs consistency (OPS-6) =="
doc_has() { grep -qF -- "$2" "$1"; }
doc_lacks() { ! grep -qF -- "$2" "$1"; }
N="$REPO/docs/NATIVE_REWRITE.md"; W="$REPO/docs/research/windows-env.md"; R="$REPO/README.md"
if doc_lacks "$N" 'RegisterHotKey(None' && doc_lacks "$N" 'v2.1.0 because' \
   && doc_lacks "$N" 'same-kind/same-payload' && doc_lacks "$N" 'installed Tauri build' \
   && doc_lacks "$N" 'probe/tests only' \
   && doc_has "$N" 'RegisterHotKey(Some(hwnd)' && doc_has "$N" 'kind-only `BroadcastCoalescer`' \
   && doc_has "$N" 'confirm_suspected_hook_removal' && doc_has "$N" 'calls `probe_mouse_hook_alive()` **only** from' \
   && doc_has "$N" 'screenshots are the v2.1.2 captures' \
   && doc_has "$N" 'derivative-work attribution are in' && doc_has "$N" '`NOTICE`' \
   && doc_has "$N" '2026-12-31 r2 follow-up' && doc_has "$N" 'same-title' \
   && doc_has "$N" 'empty frame titles only match empty' \
   && doc_has "$N" 'full-resolution callers run the top-level' \
   && doc_has "$N" 'catch_unwind' && doc_has "$N" 'WakeEvent::wait' \
   && doc_has "$N" 'tray ready-ack handshake' && doc_has "$N" '3 partial'; then
  ok "NATIVE_REWRITE: F-01/Tauri/screenshots/NOTICE/UWP/probe/r2-behavior notes synced"
else
  bad "NATIVE_REWRITE: stale strings remain or new text missing"
  for pat in 'RegisterHotKey(None' 'v2.1.0 because' 'same-kind/same-payload' 'installed Tauri build' 'probe/tests only'; do grep -nF -- "$pat" "$N" | sed 's/^/    | still: /'; done
  for pat in '2026-12-31 r2 follow-up' 'empty frame titles only match empty' 'calls `probe_mouse_hook_alive()` **only** from' 'tray ready-ack handshake'; do grep -qF -- "$pat" "$N" || echo "    | missing: $pat"; done
fi
if doc_has "$W" 'Historical research notes' && doc_lacks "$W" 'installed Tauri app' \
   && doc_lacks "$W" 'installed Tauri app' && doc_has "$W" '--allow-external-config-dir' \
   && doc_has "$W" 'install-path-guard.ps1'; then
  ok "windows-env §9: marked historical; run-on-windows usage/guards/Tauri wording updated"
else
  bad "windows-env §9 stale wording remains or new notes missing"
fi
if doc_has "$R" '`-Yes`' && doc_has "$R" 'Windows PowerShell 5.1' && doc_has "$R" '`-Confirm:$false`' \
   && doc_has "$R" 'portable/scratch copy with `-ExePath` keeps an installed app' \
   && doc_has "$R" 'releases/tag/v' && doc_has "$R" '## Build & test'; then
  ok "README: -Yes/5.1 uninstall guidance + Run ownership; build/tag sections intact"
else
  bad "README: uninstall guidance missing or counts/tag changed"
fi
if doc_has "$S/uninstall.ps1" '[switch]$Yes' && doc_has "$S/uninstall.ps1" '-Yes                 Skip the confirmation prompt' \
   && doc_lacks "$S/uninstall.ps1" 'RegisterHotKey'; then
  ok "uninstall.ps1 header/param documents -Yes"
else
  bad "uninstall.ps1 -Yes docs missing"
fi

# ===========================================================================
echo; echo "======================================================================"
echo "PASS=$PASS FAIL=$FAIL"
if [ "$FAIL" -ne 0 ]; then
  echo "FAILED CASES:"
  for c in "${FAILED_CASES[@]}"; do echo "  - $c"; done
  exit 1
fi
echo "ALL R2 OPS REGRESSION TESTS PASSED"
