# Changelog

All notable changes to SmoothScroll documented here.

Format: [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/)
Versioning: [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html)

## [2.1.8] - 2027-01-02

Refined Apple/iOS-style inertial scroll feel plus a dedicated worker thread for
Explorer UI Automation scrolling. The single built-in default style (now
`style_default_version` 6) changes from Physics `144/500/15/1.5` to Physics
`120/400/20/2.5` with flick momentum at Fine precision: 400 ms matches
Apple's 0.3–0.4 s interface-spring response, 120 px is the canonical wheel
notch, and the 2.5× acceleration cap gives ~2× fast-spin gain. One notch now
glides over ~53 frames at 160 Hz (4 px max step, ~381 ms settle); a quick
4-notch flick adds a momentum tail. Stock v5 and v2/v3/v4 default configs
migrate automatically; custom values and non-feel preferences are kept.
File Explorer UIA target resolution and `SetScrollPercent` now run on a
dedicated worker thread with latest-wins accumulation, so the ~9 ms
synchronous UIA call no longer blocks the 160 Hz engine pacer; target lookups
stay cached across jobs and stale/hidden targets re-resolve or drop safely.
Workspace/crates `2.1.8`; manifest `2.1.8.0`; VERSIONINFO/About/`--version`
`2.1.8`. `dist/smoothscroll-native.exe` **10,320,896 B**, SHA-256
`747088632b2e632ae7e7f893e0e7363cae0a91f94054cf087d8333e196373e43`.
Full `platform_probe` **63/63** (0 skipped) and `--pacer-only` **8/8** on an
unlocked Windows 11 desktop with the production runtime stopped; evidence
refreshed in `docs/evidence/{platform-probe,pacer-gate-probe}.log` (redacted).

### Changed
- **Default scroll feel**: style v6 refined Apple/iOS-style inertial Physics
  (`step=120 px`, `animation_time_ms=400`, `max_velocity=20`,
  `acceleration_max=2.5`, `flick_momentum=true`, Fine q=1, QuinticOut
  fallback, horizontal smoothing and compositor pacing on). Single notch at
  160 Hz: 53 frames, 4 px max step, 50 % at ~112 ms, 90 % at ~262 ms, settle
  ~381 ms (60 Hz: 22 frames, 10 px max, ~383 ms settle). 2 notches at 50 ms ->
  260 px (v5: 296); 12 notches at 50 ms -> 3,015 px with 38 px max step (v5:
  2,358 px / 25 px); quick 4-notch flick -> 651 px with momentum tail over
  ~638 ms (without: 521 px / 475 ms).
- **Style migration**: stock v5 configs matching `144/500/15/1.5` with default
  flags upgrade once to style v6; stock v2/v3/v4 configs matching
  `144/260/20/4` now upgrade directly to style v6; custom configs only bump
  the marker.
- **Explorer UIA worker**: `shell_scroll.rs` now resolves targets, validates
  visibility, caches lookups and applies `SetScrollPercent` asynchronously on a
  dedicated `smoothscroll-shell-scroll` thread; engine output is coalesced
  latest-wins per axis so a slow UIA call never blocks the 160 Hz pacer.
- **Docs/tests**: `docs/research/xiaomi-feel.md` §10 compares v5/v6 feel
  metrics and records the Explorer latency analysis; README/NATIVE_REWRITE
  updated; core 157 unit / app 292 unit tests including style-v6 and v5
  migration coverage.

## [2.1.7] - 2027-01-02

Apple/iOS-style inertial scroll feel. The single built-in default style (now
`style_default_version` 5) changes from Physics `144/260/20/4` to Physics
`144/500/15/1.5` at Fine precision: a 500 ms settle matching `UIScrollView`'s
normal `0.998/ms` deceleration (~500 ms time constant) with gentle
acceleration, so one notch glides over ~67 frames at 160 Hz (4 px max step,
~488 ms settle) and fast bursts no longer fly away. Stock v2/v3/v4 default
configs migrate automatically on load (live production config migrated and was
persisted); custom values and non-feel preferences are kept. Workspace/crates
`2.1.7`; manifest `2.1.7.0`; VERSIONINFO/About/`--version` `2.1.7`.
`dist/smoothscroll-native.exe` **10,315,776 B**, SHA-256
`fd1561cfb8f6bb636d525376c0f6ac74cdb37373735af0ee40431c5267e7d09c`.
Full `platform_probe` **63/63** (0 skipped) and `--pacer-only` **8/8** on an
unlocked Windows 11 desktop with the production runtime stopped; evidence
refreshed in `docs/evidence/{platform-probe,pacer-gate-probe}.log` (redacted).
Deployed to `E:\SmoothScrollRust\smoothscroll-native.exe` (same hash; previous
v2.1.6 exe backed up under
`.research/release-2.1.7/installed-before-2.1.7.exe`); production tray
restarted `--minimized` (PID **22440**).

### Changed
- **Default scroll feel**: style v5 Apple/iOS-style inertial Physics
  (`step=144 px`, `animation_time_ms=500`, `max_velocity=15`,
  `acceleration_max=1.5`, Fine q=1, QuinticOut fallback, horizontal smoothing
  and compositor pacing on). Single notch at 160 Hz: 67 frames, 4 px max step,
  50 % at ~144 ms, 90 % at ~338 ms, settle ~488 ms; 2 notches at 50 ms -> 296 px
  (was 335); 12 notches at 50 ms -> 2,358 px with 25 px max step (was 5,508 px
  / 72 px). At 60 Hz: 28 frames, 10 px max, 500 ms settle.
- **Style migration**: stock v2/v3/v4 configs matching `144/260/20/4` with the
  default flags upgrade once to the style-v5 default; version-3 default WeChat
  pass-through removal is preserved; custom configs only bump the marker.
  Engine oracle tests pin their historical `144/260/20/4` fixture so the
  v1.41 golden vectors remain unchanged.
- **Docs/tests**: `docs/research/xiaomi-feel.md` records the v5 Apple-style
  measurements; README/NATIVE_REWRITE describe the new default and migration;
  added style-v5 default/migration tests (core 156 unit, app 292 unit) and a
  command-line probe refresh for 2.1.7.

## [2.1.6] - 2027-01-02

File Explorer smooth scrolling fix. Workspace/crates `2.1.6`; manifest
`2.1.6.0`; VERSIONINFO/About/`--version` `2.1.6`.
`dist/smoothscroll-native.exe` **10,314,752 B**, SHA-256
`55eac57ab761dd1b61572927826b02357df525e0df01fed753a5164f05462561`.
Full `platform_probe` **63/63** (0 skipped) and `--pacer-only` **8/8** on an
unlocked Windows 11 desktop with the production runtime stopped; evidence
refreshed in `docs/evidence/{platform-probe,pacer-gate-probe}.log` (redacted).
Deployed to `E:\SmoothScrollRust\smoothscroll-native.exe` (same hash;
previous v2.1.5 exe backed up under
`.research/release-2.1.6/installed-before-2.1.6.exe`); production tray
restarted `--minimized` (PID **28616**). Live Windows 11 scratch validation
traced single-notch and 3-notch Explorer bursts as continuous UI Automation
scroll-percent increments over the 260 ms easing instead of one whole-notch
jump.

### Fixed
- **File Explorer / shell smooth scrolling**: classic Explorer folder views
  accumulate sub-notch wheel deltas into whole-notch steps, so feeding the
  engine's eased pulses through `SendInput` still looked stepped and delayed.
  Added a UI Automation `ScrollPattern` path for `explorer.exe`
  (`crates/smoothscroll-platform/src/shell_scroll.rs`) that applies engine
  output via `SetScrollPercent` with row/multi-column geometry and
  `SPI_GETWHEELSCROLLLINES` line scaling, caches target resolution for
  consecutive wheel events, and falls back to normal wheel emission for zoom,
  non-scrollable panes, or unavailable UIA. `WheelJob` now carries the cursor
  screen position for target resolution.

## [2.1.5] - 2027-01-01

Post-audit hardening and live Windows 11 acceptance fixes. Workspace/crates
`2.1.5`; manifest `2.1.5.0`; VERSIONINFO/About/`--version` `2.1.5`.
`dist/smoothscroll-native.exe` **10,307,072 B**, SHA-256
`ffdfeacee2d2869bdc3c849fc516b5bdced8ec952b8808d4e6075c9e396f0479`.
Full `platform_probe` **63/63** (0 skipped) and `--pacer-only` **8/8** on an
unlocked Windows 11 desktop with the production runtime stopped; deployed to
`E:\SmoothScrollRust\smoothscroll-native.exe` (same hash; previous v2.1.4 exe
backed up under `.research/release-2.1.5/installed-before-2.1.5.exe`);
production tray restarted `--minimized`. Live acceptance also covered real
Edge 160 quick-scroll Ctrl+wheel (3x travel, `ctrlKey=false`, no zoom),
high-contrast palette toggle/restore, DCT=2500 ms tray slow-double-click,
60/120/160/240 Hz pacer gates + compositor fallback/retry and end-to-end wheel
swallow. No configuration schema change (schema v3).

### Fixed
- **platform_probe CLI/diagnostics**: unknown arguments are rejected with usage
  exit 2 (only `--log`, `--redact`, `--pacer-only`, `--help` accepted); `--redact`
  emits privacy-safe output (exe paths, foreground/under-cursor/running apps,
  input devices, monitor geometry/DPI, cursor positions, tray rects); `--log` is
  created/truncated only after the runtime guard passes; log write errors are
  surfaced; exit 2 refusal is labelled `REFUSED (no run)` instead of `FAIL`;
  zero recorded checks fail; the runtime guard is re-checked before the invasive
  tray/hotkey/hook sections; the unreachable throttled pacer-gate branch is
  removed; probe clippy warnings are fixed.
- **platform_probe coverage**: end-to-end swallow verification with a
  probe-owned target window at the cursor/foreground (swallow off delivers
  `WM_MOUSEWHEEL`, swallow on suppresses delivery; cursor/focus restored; the
  swallowed counter stays as the secondary assertion); negative coverage for
  forged `WM_HOTKEY` (wrong id, no physical chord), wrong-icon tooltip,
  TaskbarCreated wrong-icon/cooldown burst and bare `F12`/`Shift+F12` rejection.
- **Scripts**: `uninstall.ps1` requires strong config evidence (default path or
  `settings.json` with `settings_schema_version`; log/ancestry-only is weak and
  needs `-ForceConfigDir`), resolves junctions/reparse points via
  `GetFinalPathNameByHandleW` before backup/delete and gates process/Run actions
  on target ownership; `run-on-windows.sh` validates `--out-dir` against
  installed/production/system/user paths, rejects `--tag` starting with `-`,
  guards `$PSStyle` for pwsh 7.0/7.1, denies the installed folder for
  `--seed-config` (also in `install-path-guard.ps1`) and fixes the default config
  dir wording; `build-windows.sh` parses args/`--help` before sourcing
  `windows-env.sh`; `setup-windows-build.sh` fails on `write_cargo_config`
  errors, checks the active/default toolchain (not any glob) and checks the
  installed Rust version; `check-font-coverage.py` imports fontTools lazily so
  `--help`/`--self-test` work without it (hint uses `uv tool`/`uvx`);
  `clean-scratch.sh` lists the currently kept dirs.
- **Engine/settings/routing**: Legacy/Pulse ring speed-cap now follows the
  natural eased per-step demand instead of the remaining target (caps no longer
  collapse the animation into a few frames; HighRes/whole-notch oracle-pinned
  paths unchanged); sub-quantum ring events no longer leave a phantom active
  batch or coast-brake drop; whole-notch rounding happens before the
  pending-limit clamp; force-enabled devices skip disabled bindings to the next
  matching profile; settings sanitize dedupes device/app+monitor bindings and
  drops empty keys; Shift quick-scroll no longer composes with horizontal
  conversion. Core is clippy `-D warnings` clean with tracked property/fuzz
  tests under `crates/smoothscroll-core/tests/properties.rs`.
- **Platform/runtime**: Win11 UWP hook-path mapping refreshes instead of
  falling back to ApplicationFrameHost after 800 ms; hook/hotkey/tray/pacer
  have bounded ready/stop waits and liveness; hotkey swaps use a fresh id and
  timeout cancellation; recent input accepts Sticky Keys/OSK/fast taps; tray
  right-click cancels the pending single-click and ready-ack TOCTOU is closed;
  wake fallback is reported; autostart handles `REG_EXPAND_SZ`, arguments and a
  missing Run key; process-cache races, device generation bumps, detached pacer
  handles and monitor fallback names fixed; runtime snapshot publishes
  monitor/elevated/Windows-app fields; second-launch handshake and
  `shutting-down`/marker ownership prevent lost launches and 12 s stale-marker
  waits; runtime toggles retry instead of dropping; cookie/legacy-cleanup/IPC
  nonce/UI-child close/panic paths hardened (`--ui-only` no longer creates
  `logs/`); quick-scroll output temporarily neutralizes its modifier around the
  injected wheel; the pacer test env seam is gated behind the probe-only
  `test-seams` feature (the app never honors it).
- **UI/UX/i18n**: tray status reflects effective Raw mode/profile scope and the
  profile picker resolves app+monitor/monitor bindings; responsive fixes for
  the profile-editor modal/validation, 900×600 rows, Devices links and About
  values; onboarding replay Finish preserves tuned settings; primary/link
  buttons show a keyboard focus ring; toasts use AccessKit alert/status roles
  and retain errors; modal headings, per-row Edit names, tab list/group
  semantics improved; Windows high-contrast palette added; tray/settings sizes
  cap to small work areas; backup cancel/status race, write-lock recovery,
  dialog Enter/restore flow, autostart error display and onboarding preview
  animation fixed; Russian plurals and copy updated; V3 card/section-label
  caching and hot-path clone reduction; `cancel_on_reversal` shown forced
  checked/disabled.
- **Engineering/docs**: added tracked `scripts/verify.sh`,
  `scripts/release-check.sh` and regression harnesses under `scripts/tests/`;
  added an `app.manifest` vs `CARGO_PKG_VERSION` sync test (16 build-support
  tests); corrected stale v2.1.4 "not released", MSRV-1.95, windows-env
  (VirtualScreen, fat LTO/unwind), run-on-windows header and redaction wording;
  `docs/evidence/platform-probe.log` is redacted (apps/monitor DPI/cursor/tray
  rects); workspace clippy warnings cleared.

## [2.1.4] - 2027-01-01

Round-2 audit fixes (see `docs/research/audit-2027-01-01.md`), applied on top
of v2.1.3, rebuilt, deployed and published. Workspace/crates `2.1.4`;
manifest `2.1.4.0`; VERSIONINFO/About/`--version` `2.1.4`.
`dist/smoothscroll-native.exe` **10,186,752 B**, SHA-256
`38bc12ae833ec633291c6729b56afc8025f842e70fbf133efa82c56b789c7993`.
Full `platform_probe` **57/57** (0 skipped) and `--pacer-only` **8/8** on an
unlocked desktop with the production runtime stopped; deployed to
`E:\SmoothScrollRust\smoothscroll-native.exe` (same hash; previous v2.1.3 exe
backed up under `.research/release-2.1.4/`); production tray restarted
`--minimized`; scratch-config smoke exercised startup + hook/pacer/hotkey +
second-launch forwarding + UI child + graceful parent-lock shutdown with no
leftover process. No configuration schema change (schema v3).

### Fixed
- **UI save merge (P1)**: a save result whose merge pulled runtime toggles or
  a repaired settings file from disk is now adopted (or local edits replayed
  onto it) instead of being discarded — the follow-up save no longer reverts
  a concurrent `enabled` toggle or overwrites a recovered config.
- **Engine correctness (P1/P2)**: Physics/Adaptive zero-target done state no
  longer keeps the old direction (same-tick tiny + reverse event); mid-batch
  precision (q) change, cap-saturated reversal, ring negative overshoot,
  HighRes+speed-cap overflow and large-dt done+cap no longer stick pending,
  truncate the first reverse notch, retract a quantum, drop queued travel or
  overshoot. 174/174 oracle rows remain exact; 4,000+4,000 fuzz cases report
  0 direction failures and 0 stuck cases.
- **UI (P2)**: Engine V3 mode cards size to their wrapped description; rerunning
  the onboarding wizard no longer applies/persists defaults before Finish;
  tray "current app" smoothing status follows the real routing decision;
  profile-delete toast no longer shows literal `{{name}}`; long-locale rows
  wrap/stack at 900×600; language picker normalizes `zh-CN`/`en-US`/empty;
  Runtime→Profile is localized; Game mode Enter works and maps display names
  to process names; segmented controls / V3 cards expose group names; queued
  success toasts are keyed and rendered in the commit-time language.
- **Platform / probe / hotkey (P2)**: F12 / Shift+F12 are rejected (Windows
  reserves F12; Ctrl/Alt/Win+F12 stay valid) and invalid accelerators are
  terminal instead of retrying forever; tray double-click delay follows the
  Windows DCT ceiling (200–6000 ms); probe pacer gate is ±3% at
  60/120/160/240 Hz over 2 s with compositor-availability/`is_compositor_active`
  assertions, bounded `DwmFlush` sampling, `SendInput`-failure skips and a
  `hook_swallowed_count` swallow assertion; probe exit codes 0/1/2/3; unlock/
  resume refresh is coalesced; UWP stale cache is ≤800 ms on the hook path
  (empty titles no longer wildcard); monitor cache fills are generation
  checked and display invalidation clears target caches; a pre-created
  manual-reset wake event is rejected in favour of a private unnamed event;
  pacer resync threshold is 2 periods; tray ready uses an ack handshake and
  hotkey ready has a 1.5 s timeout.
- **Runtime (P2)**: shutdown wait is the bounded 12 s budget (pacer 2 + tray
  1.5 + toggle 1 + graceful UI close 5 + flush 1.5 + margin 1); cleanup waits
  for a graceful UI-child close before killing it; startup settings signature
  is read from the same bytes and legacy-key cleanup revalidates under the
  lock; engine worker spawn is fallible/retried and the runtime loop is wrapped
  in `catch_unwind` with emergency cleanup; watchdog re-sends Close; relative
  `--config-dir` is rejected; the second-instance fallback claim keeps the
  file for the next rename attempt.
- **Ops / docs (P2)**: `uninstall.ps1` keeps a Run value that points at a
  different exe (`-ForceRunValue` overrides), adds `-Yes` for non-interactive
  use (Windows PowerShell 5.1 can't bind `-Confirm:$false` through `-File`;
  README updated); deploy targets are checked against the production config
  tree and system/user directories; `run-on-windows.sh --version/--help`
  exits cleanly; `build-windows.sh --help` no longer deletes the artifact and
  verifies PE version; `NATIVE_REWRITE` §9 / `windows-env` §9 / audit docs /
  evidence logs updated.
- **i18n (P2)**: the 138 `native.*` / `settings.*` keys are translated into
  the other 12 locales (all 14 locales now carry 671 keys); the stale
  `monitor_profiles.description` is retranslated; `language.id` is
  “Bahasa Indonesia”; zh punctuation / missing clause fixed; key-coverage test
  added. Font coverage stays 1,500 / 0 missing.

### Known remaining (P3)
- `cancel_on_reversal` is still inert while the Advanced tab shows it as an
  enabled toggle; hotkey-thread liveness notification after `GetMessageW`
  failure; hotkey swap double-id rollback; real GUI/DPI/DCT>2 s/RDP/lock-screen/
  touchpad verification; MSRV 1.95 re-check; screenshots not recaptured.

## [2.1.3] - 2026-12-31

Released 2026-12-31: all findings of `docs/research/audit-2026-12-31.md`
(P1, P2, and the remaining P3 list) fixed with regression tests, rebuilt,
deployed and published. Workspace/crates `2.1.3`; manifest `2.1.3.0`;
VERSIONINFO/About/`--version` `2.1.3`. `dist/smoothscroll-native.exe`
**10,002,944 B**, SHA-256
`c2b7644d485505b159af35e48a8b2d380d1ab7b2e9dbe3d8bc242e1b336fedd7`;
full `platform_probe` **54/54** and `--pacer-only` **5/5**; deployed to
`E:\SmoothScrollRust\smoothscroll-native.exe` (same hash; previous exe
backed up under `.research/release-2.1.3/`) and production tray restarted
`--minimized`. No configuration schema change (schema v3).

### Fixed
- **Engine worker recovery (P1-1)**: restarting a dead engine worker now
  rebinds the pacer's shared tick sink to the new channel
  (`EngineTickSink`/`bind_engine_channel`); previously the pacer kept sending
  `Tick` to the dead worker's channel, leaving smoothing permanently dead and
  the idle gate open (continuous `DwmFlush`/timer wakeups) after a worker
  panic.
- **Engine instant / reduce-motion (P1-2)** and **reversal / coast-brake
  (P1-3)**: same-tick instant events no longer discard earlier pending travel
  when the routed quantum is 12/120, and a finished-but-still-draining ring or
  instant batch now counts as active so opposite-direction events cancel the
  backlog and `coast_brake_on_reversal` fires (previously the old direction
  kept emitting; e.g. +2615 px after three reverse notches in Pulse cap dip).
  Added 9 regression tests; oracle vectors remain 174/174.
- **Speed-cap tails (P2-6)**: with `max_speed_px_s` active the library target
  is bounded by drain time (Physics ≤13 s, ring ≤32 s; oracle-pinned
  floors) and the **live runtime** additionally drops a pending tail 5 s
  after the last wheel input, so users never experience 32 s trailing
  scroll; the 192 s worst-case ring tail is gone.
- **Tray broadcasts / recovery (P1-4, P2-4)**: resume/display/session
  broadcasts coalesce by kind (alternating power payloads can no longer bypass
  the cooldown), the tray→runtime channel is drained in bounded batches, the
  tray readiness handshake is bounded (1.5 s, detach without join), and
  `TaskbarCreated` re-add failure or host-thread death emits `TrayEvent::
  TrayLost` so the runtime respawns the tray host; `stop_tray` is bounded too.
  Monitor/refresh caches are invalidated on display/session/resume events and
  `primary_refresh_hz()` no longer enumerates all displays every 2 s.
- **Timer pacing (P2-1)**: the high-resolution waitable timer now schedules
  against absolute deadlines instead of re-arming a relative period after
  every wake; measured timer rates improved from 58.7/152/221 Hz to
  ~59.7/160/240 Hz at 60/160/240 Hz, with late-frame resync and unchanged
  idle-gate/stop behavior.
- **Hook hot path (P2-2, P2-3)**: UWP frame-host targets use a validated
  `UWP_TARGET_CACHE` (root/frame PID/monitor/TTL/child HWND+PID; no per-hit
  frame-title read) with a 2 s process creation-time revalidation grace, and the
  hook path skips unused title/display/exe_path metadata; foreign injected
  non-marker events skip target resolution (`--allow-injected` resolves the
  cursor target in the runtime). Cursor-stall liveness now requires Raw Input
  activity and a two-tick Raw-only mismatch is confirmed by one same-position
  marker probe (or an elevated cursor target) before reinstalling, preventing
  reinstall churn from a swallowing foreign hook/UIPI hover/touchpad stream.
- **Runtime lifecycle / settings (P2-5, P2-7, P2-8, P2-9, P2-12)**: durable
  fsync is kept for `settings.json` while ephemeral IPC (`ui-runtime.json`,
  `ui-request.json`, `second-instance.json`, `runtime-cookie`, `quit-request`)
  uses non-durable atomic writes; one-shot launch flags are per-request and
  no longer stick to later tray/settings opens; a `shutting-down` marker lets
  a second launch wait out cleanup instead of being swallowed (with cookie
  ownership checks in cleanup); `SettingsSaveOutcome::Saved` returns the
  signature computed under the settings lock so pollers cannot cache a
  concurrent writer's hash; the UI-child watchdog waits up to 8 s for the
  close/save path instead of force-exiting after 1.5 s (forced exit is now
  status 1).
- **UI (P2-10, P2-11, P2-13)**: backup import applies the imported language to
  the live `I18n` immediately; profile/assign/exclude/delete/import/hotkey
  success toasts are deferred until a save commits and write-lock edits no
  longer show a false "saved" (edits stay dirty with one explicit locked
  error; "Keep current & unlock" merges them into the clean disk state, or
  explicit reset discards them); tray→settings switches clear the tray
  `MaxInnerSize` before applying the 900×600 min / 1040×720 inner size; backup
  import is capped at 2 MiB before reading; locale-sync, write-lock/toast
  policy, clean-unlock, viewport-command and import-size tests added.
- **UI persistence async (P2-5)**: normal debounced saves, backup export,
  backup import parsing and unlock/reset writes now run on a FIFO
  persistence worker (`ui/jobs.rs`); the egui frame thread only enqueues jobs,
  polls outcomes and shows busy/disabled states, while closing drains the
  bounded queue and falls back to the bounded synchronous flush. Write-lock,
  merge, signature and deferred-toast semantics are preserved; import no
  longer re-parses on the frame thread.
- **Ops / scripts / probe (P2 ops)**: `run-on-windows.sh` canonicalizes Win32
  trailing-dot/space/junction aliases and enforces installed/prod/scratch
  guards (including app-args `--config-dir`), propagates window/capture/stop
  failures as non-zero, and rejects missing/invalid args JSON;
  `build-windows.sh` pins `-p smoothscroll-app --bin smoothscroll-app`,
  rejects conflicting cargo args and removes stale app artifacts;
  `clean-scratch.sh` resolves physical paths/refuses symlinked components;
  `uninstall.ps1` requires stronger SmoothScroll config evidence / restricts
  `-RunValue` (with `-ForceConfigDir`/`-ForceRunValue` overrides);
  `win-capture.ps1` clears stale files and fails without a window (unless
  `-FullOnly`); `setup-windows-build.sh --check` validates `ld`/`ar`/std/CRT;
  `platform_probe --log` rejects missing/`--`-prefixed/empty values, treats
  log-create failure as fatal (exit 2), and its resume check now expects one
  `SystemResume` for the automatic+suspend pair, coalescing the immediate
  alternate and accepting it again after the 2 s cooldown.
- **Smaller fixes**: UNC verbatim paths (`\\?\UNC\…`) are stripped back to
  `\\server\share\…` for HKCU Run; `path_is_windows_app` requires a
  `\WindowsApps` path component; stale hook docs updated; unused UI dead code
  warning removed.

### Fixed (second round — remaining P2/P3)

- **Core P3 (F4–F8)**: `RoutingIndex`/per-thread fingerprint cache for large
  routing surfaces (big config 23.1 µs → 8.4 µs automatic; runtime adopts a
  per-snapshot index for the ~0.13 µs path); `EffectiveConfig` no longer
  clones `motion_options` (0 allocs/event); `ScrollEngine::step_into` reuses
  the worker's output buffer (1.00 → 0 allocs/frame); unified
  `animation_time_ms` contract **10..=2000 ms** across sanitize/engine/UI
  (oracle-pinned); non-finite T falls back to 220 ms so a hand-built
  `EffectiveConfig` cannot leave `has_pending()` stuck. 7 new core tests,
  174/174 oracle unchanged.
- **Hook / input / wake**: hook message loop now uses
  `MsgWaitForMultipleObjectsEx` on the stop event (no `PostThreadMessage`
  dependency) with an RAII teardown guard (panic-safe unhook/unregister/
  destroy); failed touchpad enumeration backs off 2 s, transient empty
  snapshots preserve known touchpad identities, failed classifications are
  not cached, handle→device cache entries expire after 5 s; `WakeEvent::wait`
  backs off repeated near-instant signaled waits so a pre-created manual-reset
  event cannot spin the main loop.
- **Hotkey / tray / single-instance**: hotkey is registered window-scoped on
  the hidden random-class message-only host with id + vk + modifier +
  physical-chord validation (a forged `PostMessage`/`PostThreadMessage`
  without the chord held is ignored; only real `SendInput` input passes);
  tray tooltip posts are icon-id gated and `TaskbarCreated` re-adds are
  rate-limited to 1/s; `acquire_single_instance_status` distinguishes
  `Acquired`/`AlreadyRunning`/`Error` (an unexpected `CreateMutexW` failure
  logs and starts without the guard instead of silently exiting).
- **Runtime P3**: lock-screen unknown foreground no longer counts as
  unlock; log flush records a timed-out attempt so the defensive second flush
  does not wait another 1.5 s; hotkey service unavailability is terminal
  (no infinite 5→60 s retry); runtime toggle `Saved` branch reconciles HKCU
  Run for concurrent Reset/Import `start_with_os` changes; second-instance
  claim is atomic with mtime checked on the claimed copy; a pending
  `ui-request.json` is claimed and forwarded after a child exits; `--ui-only`
  reports effective hotkey state; empty `--config-dir` panic logging never
  falls back to production; `parse_ints` requires exactly N components.
- **UI P3**: `i18n::tf` is single-pass (substituted values are never
  re-expanded); hotkey recorder surrenders focus so a Space/Enter chord cannot
  be re-armed by egui's synthetic click; `--ui-only` unlock/reset are
  in-memory only; backup import preserves the current
  `onboarding_completed_at` when the backup has `None`; cheap per-frame clone
  reductions in Apps/Assign/Excluded/Devices.
- **Build/tests**: pure `build.rs` helpers moved to `build_support.rs`;
  15 tests now run under `cargo test -p smoothscroll-app` (manifest version
  replacement bounded to the `<assemblyIdentity>` tag).
- **Font coverage (P1-5 from `docs/research/audit-2026-12-31.md`)**: the
  `native.a11y_try_preview` string (`assets/i18n/extra-zh.json`) uses `条`
  (U+6761), which was absent from both bundled Noto Sans SC subsets. Added
  `条` to `.research/fonts/glyphs.txt` (1,708 codepoints) and rebuilt
  `NotoSansSC-Regular.ttf` / `NotoSansSC-Bold.ttf` with the documented
  fontTools command: Regular 595,976 B / Bold 607,940 B, 3,028 glyphs /
  1,642 cmap codepoints (old 3,026 glyphs / 1,641 cmap; old cmap is a strict
  subset, 0 codepoints lost; byte-identical reproducible builds). Coverage is
  now **1,500 / 0 missing** (1,495 bundled + 5 egui-default-only).
- **`scripts/check-font-coverage.py`**: the Rust literal scanner now decodes
  `\u{...}` / `\xNN` escapes, scans non-ASCII char literals (`'条'`,
  `'\u{6761}'`), and keeps raw strings verbatim; added `--self-test`
  (17 scanner + 11 escape-decoding fixtures). The scan of the current tree
  still yields 1,500 unique codepoints.
- **Docs**: corrected the stale pre-fix coverage counts to `1,500 / 0` in
  `README.md`, `docs/NATIVE_REWRITE.md` and the 2.1.2 verification notes in
  this file; refreshed Noto Sans SC sizes/glyph/cmap stats.

### Tests
- `python3 scripts/check-font-coverage.py` PASS (1,500 / 0 missing, rc 0);
  `python3 scripts/check-font-coverage.py --self-test` PASS;
  `python3 scripts/gen-app-ico.py --check` OK.
- Final integrated verification (2026-12-31, v2.1.3): core **140** unit +
  **174/174** oracle; platform **56** Windows / **13** host-pure; app **223**
  unit + **15** build-support integration tests (both thread modes); probe
  **5** (+1 ignored); `cargo check --workspace --all-targets` 0 warnings;
  `cargo fmt --check`; core `clippy -D warnings`; font coverage 1,500/0 +
  `--self-test`; `gen-app-ico.py --check`; ops harness **124/124**; full
  `platform_probe` **54/54** and `--pacer-only` **5/5** on the unlocked
  desktop with the production runtime stopped.

## [2.1.2] - 2026-12-24

Released 2026-12-24: the workspace/app version is bumped `2.1.1 → 2.1.2`
(Cargo workspace/lock, `app.manifest` `2.1.2.0`, VERSIONINFO `2.1.2`, About
footer, `--version`), `dist/` is rebuilt and the installed binary is updated.
This release contains all fixes from the 2026-12-24 full audit
(`docs/research/audit-2026-12-24.md`) and its hardening passes, plus the
fifth pass completing the remaining UI-14 accessibility items.

### Fixed
- **Autostart**: corrupt/unreadable/newer-schema settings no longer cause the
  startup HKCU Run reconciliation to delete the existing autostart entry
  (`start_with_os=false` was only the fallback default).
- **Runtime toggle**: a merged toggle save now also applies concurrent
  hotkey/pacer changes and advances the mtime only after them; the toggle
  decision reloads pending on-disk settings first so a UI save in the same
  loop iteration is not swallowed.
- **Scratch/portable instances**: a custom `--config-dir` now gets its own
  single-instance mutex (the default config dir keeps the historical
  `SmoothScrollNative` name), so a scratch/portable runtime can run alongside
  the installed app; second-launch activation retries briefly and logs when
  the running instance is unreachable.
- **UI close/quit**: pending edits are retried (3 bounded attempts) before the
  window closes, instead of a single attempt on a 250 ms lock wait.
- **Backup export guard**: `is_live_config_target` resolves existing paths and
  normalizes Win32 trailing dots/spaces, closing the `settings.json.` alias
  bypass; `write_file_atomic` syncs the temp file before rename.
- **Platform hardening**: tray single-click timer id and hotkey id are now
  per-launch random; tray/hotkey/hook host windows ignore forged `WM_CLOSE`;
  message loops ignore window-targeted `WM_QUIT` (thread-queue quit only).
- **`panic.log`**: written through the rotating 4 MiB × 3 append helper.
- **Uninstaller**: runs on stock Windows PowerShell 5.1 (guarded `$PSStyle`);
  refuses a `-BackupRoot` inside `-ConfigDir` before any action; requires the
  config dir to look like a SmoothScroll config dir; normalizes Run/exe paths;
  backs up the config before removing the Run value. README commands now pass
  `-ExecutionPolicy Bypass` and document PS 5.1/7 and `-Confirm:$false`.
- **`build-windows.sh`**: honours `CARGO_TARGET_DIR`, rejects
  `--target/--target-dir/--profile`, de-duplicates `--locked`, and fails when
  the expected exe is missing instead of leaving a stale `dist/`.
- **`setup-windows-build.sh --check`**: exports `RUSTUP_HOME`/`CARGO_HOME`,
  validates `cargo`/`rustc` output and the pinned 1.100.1 version.
- **Hygiene/docs**: `.gitignore` ignores `.cargo/`; `.gitattributes` pins LF
  for scripts and marks binary assets; README/NATIVE_REWRITE test counts
  updated (platform 26 / app 114); NATIVE_REWRITE "119 app tests" → 111.

### Tests
- app 114/114 (both thread modes; +3: per-config mutex naming, autostart
  write-lock skip, export-alias guard), platform 26 Windows / 9 host (+2:
  random hotkey/timer ids), core 98 + 174/174 oracle unchanged; fmt/check/
  core clippy clean.

### Fixed (second pass: priority real issues from the audit)
- **Engine overflow guard (E-4)**: the per-axis pending limit now also bounds
  first high-res events and `Wheel`/Adaptive rolling (clamping the event's
  contribution instead of dropping it). Extreme but sanitized settings
  (step 500, accel 20, quick ×10, device ×5, span 1.35) could queue millions of
  units and keep the pacer running for minutes after output finished; the
  high-res rolling reset oracle behaviour is unchanged (174/174).
- **Engine ring drain (E-2/E-3)**: `all_finished`/instant paths clear
  `legacy_residual` and stop adding clamp debt; the non-finished drain clamps
  `target_total` to `final_target`. Appending events during a drain window no
  longer overshoots and steps back (also covers WholeNotch grace drain at
  q=120).
- **Engine mixed-mode handoff (E-1)**: switching between Physics and
  ring/Pulse/Legacy/WholeNotch/instant within one scroll no longer drops
  in-flight travel or retracts; Adaptive handoff also covers HighRes events.
- **Routing**: physical horizontal input in a `vertical_to_horizontal` app is
  no longer captured/flagged as a vertical conversion (Raw passthrough is
  preserved); Ctrl+zoom's Raw check uses the overlaid profile output mode;
  `Win` chords are no longer stolen by zoom/quick scroll.
- **Reset to defaults (UI-2/UI-3)**: reset now uses the same persisted
  reset/unlock path as the write-lock dialog — keeps language and onboarding
  state, unlocks saving, saves under the settings lock (busy lock = error, not
  a fake "Saved"), updates theme, and wakes the runtime; `poll_settings_reload`
  reconciles HKCU Run when Reset/Import/unlock-reset changes `start_with_os`.
- **Quit fallback (UI-5/R08)**: if the runtime cookie/tray host is unavailable,
  the UI writes a one-shot `quit-request` marker that the runtime loop honours
  (removed at startup so stale markers are harmless).
- **Dialogs (UI-6/7/8/9/10/11/12)**: Assign/Profile "save unchanged" is no
  longer an error; moving an existing assignment to another app/monitor
  removes the old binding; onboarding try-it preview accumulates and eases
  scroll state; device step/speed/reverse override can return to "inherit
  global" (`None`) and shows the hint only while inheriting; Shift+Wheel
  options use distinct labels ("Keep Shift + Wheel vertical (default)" vs
  "Convert Shift + Wheel to horizontal"); "Saved" toasts are deferred until
  the debounced save actually succeeds in the UI child.
- **Runtime/config robustness**: settings/runtime change detection uses an
  FNV-1a content signature instead of mtime alone; `--config-dir` with an
  empty/whitespace value or missing value fails with exit code 2 instead of
  silently using the production config dir; tray icon installation retries
  every 5 s when `NIM_ADD` fails at startup; default-style migration and
  legacy-key cleanup persist under the settings lock and only rewrite a file
  that is byte-identical to what was parsed; instance keys canonicalize custom
  config dirs (default dir keeps its historical hash for upgrade
  compatibility); wake event names include the per-launch runtime cookie;
  elevated-focus exit re-baselines the raw-input liveness tracker on the first
  unblocked tick instead of reinstalling the hook.
- **Platform**: `GetRawInputDeviceList` retries with the updated count on
  `ERROR_INSUFFICIENT_BUFFER`; an enumeration failure no longer clears
  `TOUCHPAD_IDENTITIES` or bumps the device generation.
- **Scripts**: `run-on-windows.sh` validates `--name`/`--tag`, resolves paths
  with `ntpath`, rejects deploying into the installed app folder or using the
  production config dir (script option, app args, or seed path), requires
  `--config-dir` inside the scratch root unless `--allow-external-config-dir`;
  `build-windows.sh` verifies PE resources before copying and supports
  `SMOOTHSCROLL_DIST_DIR`; `build.rs` fails release builds without PE
  resources, tracks `WINDRES`/`RC`/`CC`/`TARGET`, derives the manifest identity
  version from the package version and parses prerelease version components
  correctly; `app.manifest` identity updated to 2.1.1.0.
- **i18n**: fixed the mixed-Chinese `pt-BR` zoom-invert description; removed
  the unreferenced zh-only `motion_v3.remember`.

### Tests (second pass)
- core **104** unit tests (+4: mixed-mode switches, ring-drain follow-up,
  whole-notch grace drain, extreme-settings bound) + **174/174** oracle;
- platform **26** Windows / **9** host; app **117** both thread modes (+3:
  content-signature same-mtime detection, empty `--config-dir` rejection);
  fmt/check/core clippy clean; font coverage 1,458 cp / 0 missing;
- live scratch-config smoke (locked desktop): empty `--config-dir` exits 2;
  `quit-request` marker exits runtime in ~1 s with clean shutdown; stale
  marker ignored on startup; second launch exits in 122 ms and spawns the UI
  child; no leftover processes;
- rebuild (candidate, not deployed): **9,665,536 B**, SHA-256
  `221bd1df8267362e0ee743b2c7fb9948acb26f89076d0a8afc2f7304e7a38297`;
  `dist/smoothscroll-native.exe` remains the v2.1.1 artifact
  `39a2fc45…3891c`.

### Fixed (third pass: remaining worthwhile P3 / i18n / hardening items)
- **Engine/settings (S-1/S-2/E-5/E-6/R-4/R-5/R-6/S-3/S-4)**:
  nested unknown fields in `motion_options`, `modifier_passthrough`,
  `profiles`, `device_profiles`, `monitor_profiles` and
  `app_monitor_profiles` now round-trip through load/save/merge/migration/UI
  edits; `max_speed_px_s` 0/negative/non-finite = unlimited (matching the
  engine); extreme finite `delta`/non-finite timestamps from the public API
  are clamped/ignored; profile IDs are sanitised (trim, drop empty/
  `__disabled__`/duplicate first-wins, prune dangling bindings); modifier
  passthrough now also covers physical horizontal input; `Alt` precision
  follows the vertical gesture; `touchpad_pixel_multiplier` is applied once
  (was squared for non-1.0 values); hotkey values are canonicalised, empty =
  disabled, malformed/`Ctrl+Alt+Del` → default; inert fields documented for
  schema compatibility; duplicate/partial JSON rules pinned by tests.
- **Runtime/config/CLI (R14–R26)**:
  corrupt/unreadable backups are deduplicated, pruned to the last 5 per tag,
  accurately logged and non-UTF8 tagged `corrupt`; `merge_settings_diff` no
  longer resurrects a latest-deleted unknown field as `null`; legacy-key
  cleanup detects the parsed top-level key (not raw substring) with accurate
  logs; UI-child exit status propagates (eframe failure → exit 1) and the
  child is tied to the runtime by a per-launch `runtime-parent-<cookie>.lock`
  sentinel (PID fallback only when byte-range locks are unavailable);
  `try_wait` errors reap the child instead of forgetting it; startup
  config-dir failure writes `%TEMP%\SmoothScroll-startup-error.log` and
  `APPDATA`-absent fallback uses LOCALAPPDATA/TEMP (never cwd); `--ui-only` is
  strictly read-only (no migration save/backup/config-dir creation);
  logs use unix-ms timestamps everywhere, surface dropped-line counts and
  skip duplicate flushes; SendInput failures are counted/logged, a finished
  engine thread is detected/restarted, the snapshot publishes the actual
  pacer running/compositor/fallback state, dead pacer and failed hotkey
  registration are retried; a deleted settings file clears the write-lock
  after two polls; `is_live_config_target` also blocks `logs/*`,
  `second-instance.json`, `quit-request`, `runtime-parent-*.lock` and
  canonical aliases; CLI gains `--help`, strict argument/value validation
  (exit 2), drive-relative `--config-dir` rejection, OS-UI-language
  fresh-install default, orphan temp/lock sweep, and second-launch forwarding
  of `--tab`/`--tray-panel`/`--scroll`/`--topmost`/`--no-auto-close` through
  `second-instance.json`; tray tooltip state is localized via
  `tray.status_on/off`.
- **Platform (F-01 completion/F-05/F-06/F-07)**:
  tray/hook/hotkey hosts stop through private stop events (forged
  `WM_QUIT`/`WM_CLOSE`/`WM_DESTROY`/`WM_SYSCOMMAND`/`WM_NCDESTROY` ignored);
  hotkey uses thread-scoped `RegisterHotKey(None, random_id, …)` + a
  message-only random-class control window, validating thread-queue
  `WM_HOTKEY` id/vk; tray `WM_TIMER` requires an armed flag plus the random
  id; hook target resolution and `Enum*` callbacks are wrapped in
  `catch_unwind`; `Pacer` clears its running/compositor state on exit/panic;
  probe's live-runtime guard also checks the hook host window and exact
  runtime process images, and probe gains `--help`; new
  `platform::system_ui_language()` (BCP-47) and `HOOK_WINDOW_CLASS`; five
  unused `windows` crate features removed.
- **UI/i18n (UI-13..UI-24, I18N-4/5, R24b)**:
  dialogs converted to `egui::Modal` (blocked background, focus/scroll trap,
  topmost-first Esc, toasts above modals); custom toggles/nav/V3 cards/
  sliders/icon buttons expose AccessKit roles/labels and focus rings; hotkey
  recorder Cancel/Clear/Esc/blur behavior fixed (Win capture added in the
  fourth pass below); About/backup/loading/hook-status/pacer labels localized (new
  `native.*` en/zh keys, egui version dropped from the footer); About shows
  unknown hook state neutrally and no duplicate hook row; sidebar/tray/About
  agree on unknown vs failed hook; toast fade-out repaired; theme text tokens
  meet WCAG AA (dark/light `faint`, light `green`/`red`/`amber` and soft
  fills); plural helper for "Assigned to N apps"; `unlock_keep_current`
  re-reads disk under the settings lock (adopts fixed/deleted file, still
  overwrites corrupt/newer-schema); S-1 extras preserved in monitor bindings
  and `reset_v3`.
- **i18n (I18N-1/2/3)**: all 13 non-English locales now carry the full
  533-key `en.json` set: `motion_v3.*` (53 keys) and
  `settings.easing_curve.physics_note` translated, stale `motion_v3`
  descriptions refreshed, `zh` untranslated `refresh`/`environment_override`/
  `restart_required`/`worker_*` translated, `pt-BR` mixed-Chinese fixed,
  orphan `motion_v3.remember` removed. Noto Sans SC subsets rebuilt for 42
  new codepoints (plus U+6761 `条` in the 2026-12-31 follow-up: Regular
  595,976 B / Bold 607,940 B; 3,028 glyphs / 1,642 cmap codepoints);
  `glyphs.txt` 1,708 codepoints; coverage 1,500 / 0 missing.
- **Ops/docs**:
  `THIRD-PARTY-NOTICES.md` added (bundled Noto OFL; egui default fonts
  Ubuntu-Light UFL 1.0, Hack MIT + Bitstream Vera, egui-icons MIT; egui/
  eframe/winit + full license texts) and linked from README;
  `app.manifest` now declares Windows 10/11 supportedOS only and VERSIONINFO
  `LegalCopyright` references LICENSE + notices; `build-windows.sh` checks the
  new markers; `build.rs` tracks more env inputs, sorts SDK versions
  numerically, fixes prerelease quads and stops shell-interpolating `CC`;
  uninstaller `-RemoveBinary` only deletes the known exe names (else
  `-ForceRemoveBinary`), refuses roots/system/user-profile dirs, verifies
  backups by file list + size + SHA-256 before removing config/Run;
  `run-on-windows.sh`/`win-capture.ps1` verify PID→exe before stopping, escape
  WQL, pin `-ExePath`, capture the full virtual desktop, validate
  `-Tag`/`-ProcessName`, report missing tools/drives; `gen-app-ico.py` gains
  `--help`/`--check`/`--output`; toolchain bootstrap pins rustup-init 1.29.4
  and six MinGW `.deb` hashes in `scripts/toolchain.lock`; new
  `scripts/clean-scratch.sh`; `windows-env.md` updated (installed path,
  `$HOME` note, `.research` cleanup).

### Tests (third pass)
- core **124** unit (+20) + **174/174** oracle; platform **34** Windows (+8) /
  **9** host; probe **5** (+1 ignored); app **164** both thread modes (+47
  total over round 2); fmt/workspace check/core clippy clean; font coverage
  **1,500 / 0 missing**; `gen-app-ico.py --check` ok; `setup-windows-build.sh
  --check` OK (6 pins); `bash -n` all scripts.
- candidate release build (not deployed): **9,852,416 B**, SHA-256
  `4c5bf860a2db4169fcb84a560b3d84b5f05b0e32c83de520ede52d8e805b576a`;
  PE manifest/VERSIONINFO markers verified (Win10/11 GUID only, LegalCopyright
  notice); `--version`/`--help` side-effect free; `dist/` untouched
  (`39a2fc45…3891c`).
- live scratch-config smoke (locked desktop): startup logs; second launch with
  forwarded flags exits 0 in 140 ms and spawns the UI child; a second request
  forwards `UiLaunchOptions { tab: Some("advanced"), scroll: Some(200.0), … }`;
  `quit-request` exits runtime + child cleanly; CLI guards exit 2; invalid
  config dir → exit 1 + `%TEMP%` startup log; `--ui-only` leaves a corrupt
  settings file untouched with no backup.

### Fixed (fourth pass: unlocked-desktop verification & remaining items)
- **Request consumption race (R18)**: `ui-request.json` and
  `second-instance.json` are now claimed atomically (rename to
  `*.processing-<pid>-<nonce>`, then read/remove) so a request written between
  read and delete is not lost and same-timestamp rewrites are seen without an
  mtime gate. The UI child no longer deletes the request after reading; a
  runtime child exit with a pending forwarded request reopens with the same
  action/options; stale processing copies are cleaned at startup and included
  in the stale-file sweep / live-config export guard. New claim tests.
- **Win hotkey recording (UI-19 residual closed)**: new
  `platform::current_modifier_state()` reads the physical Ctrl/Alt/Shift/Win
  state; the recorder combines it with the key event so `Win+…` chords can be
  captured (e.g. `Shift+Win+F12`), saved, registered and triggered; hook
  `read_modifiers` again reports Win (so `Ctrl+Win+wheel` passes through per
  R-3); `recorded_accelerator` helper + tests; hotkey hint/description updated.
- **`clear_inertia_on_press` now works**: the engine worker polls physical
  modifiers during motion and clears inertia only on a no-modifier→modifier
  press edge when the setting is enabled (a modifier held at motion start,
  e.g. Alt precision, keeps scrolling). Pure helper + tests.
- **Tray→settings placement**: switching from the compact tray panel back to
  the full settings window now re-centers in the tray's monitor work area
  (`settings_position`), instead of keeping the tray's top-left and pushing
  the larger window partly off-screen near a screen edge.
- **Broadcast duplicate coalescing (F-01 residual)**: tray coalesces repeated
  same-payload `WM_DISPLAYCHANGE`/`WM_WTSSESSION_CHANGE`/`WM_POWERBROADCAST`
  events within 150 ms while still delivering distinct payloads (e.g.
  `PBT_APMRESUMEAUTOMATIC` + `PBT_APMRESUMESUSPEND`).
- **Probe test isolation**: the hook-host guard unit test skips with a note
  when another SmoothScroll runtime already owns the hook host window.
- **Licensing (OPS-24)**: new root `NOTICE` (native rewrite Copyright 2026
  Mr-ZeLong and contributors; derivative of the original project by Nguyen
  Quang Truong; FSL-1.1-Apache-2.0); root `LICENSE` text unchanged; README and
  `THIRD-PARTY-NOTICES.md` reference it.
- **Docs/privacy (OPS-15/OPS-19)**: all six README screenshots re-captured from
  the current v2.1.1 build (footer unchanged, new UI/Engine V3 text); local
  user/home paths in tracked docs and evidence are anonymized to
  `<user>`/`$HOME` with an anonymization note in `windows-env.md` (git history
  untouched; touched evidence logs normalized to LF).
- **MSRV verified**: Rust 1.95.0 passes `cargo check --workspace --all-targets`
  and a release build of `smoothscroll-app` (binary runs and reports
  `SmoothScroll 2.1.1 (native Rust)`); the temporary 1.95 toolchain was
  removed afterwards.

### Tests (fourth pass)
- core **124** + **174/174** oracle; platform **34** Windows / **9** host;
  probe **5** (+1 ignored); app **170** both thread modes (+6: request claims ×2,
  Win recorder, clear-inertia edge, settings placement ×2); fmt/check clean;
  font coverage **1,500 / 0**; `gen-app-ico.py --check` / `setup --check` OK.
- **unlocked-desktop full `platform_probe` 54/54** (`docs/evidence/
  platform-probe.log`), `--pacer-only` **5/5** (`pacer-gate-probe.log`);
  live GUI verification: six tabs/pages, reset/backup modals (backdrop blocks,
  Cancel/Esc close), onboarding steps 1→2, tray panel 672×861, second-instance
  forwarding, tray→settings centering, real `Ctrl+Alt+S` toggle, real
  recorded `Shift+Win+F12` toggle, hotkey registration failure/backoff then
  auto-recovery while the production instance held the key.
- intermediate working-tree build **deployed to the installed path**
  (`E:\SmoothScrollRust\smoothscroll-native.exe`; previous v2.1.1
  `39a2fc45…` backed up as `.research/audit-20261224/installed-before-r4-39a2fc45.exe`):
  **9,859,584 B**, SHA-256
  `6d3a72f3980c77740539656cf694d364874fb3a6ff594b93d0cdd8a49f50bd3b`;
  smoke-tested from the installed path (`--version`, About UI, hook/pacer/hotkey,
  clean quit) with a scratch config; production config/HKCU Run untouched;
  at that point `dist/` was still the old v2.1.1 artifact (`39a2fc45…3891c`,
  9,649,664 B); it is superseded by the 2.1.2 release build below. R06
  cross-session dual-instance remains intentionally not implemented.

### Fixed (fifth pass: UI-14 completion + 2.1.2 release)
- **UI-14 accessibility completion**:
  - Every single-line `TextEdit` now has an explicit accessible name
    (`widgets::text_input` → `Response::accessible_name`); the profile-name
    field additionally uses `labelled_by` with its visible "Profile name"
    label. Covered: profile name, backup export/import paths, game-mode
    search, running-app search (Assign), app filter (Excluded), manual
    process-name inputs (Assign/Excluded), vertical-to-horizontal app input.
    Eight new localized `native.a11y_*` keys (en/zh; other locales keep the
    existing English fallback).
  - Every `ComboBox` (`widgets::select`) now sets an explicit accessible name
    from its visible/localized label: reduce motion, display language,
    Shift+wheel behaviour, wheel compatibility, easing curve, monitor profile
    (`monitor_profiles.select_profile_aria`), profile-editor easing/shift/
    output, Assign profile/monitor, tray app profile and V3 precision.
  - Painted decorative visuals expose localized image descriptions + hover
    text: easing curve preview (mode + tail-to-head ratio), A/B motion bars
    (side, current value, playhead time, settle time) and the onboarding
    try-it scroll preview; the three SmoothScroll logo images carry
    `alt_text("SmoothScroll")`.
  - Roving arrow-key focus for composite controls: sidebar tab list
    (Up/Down wrapping, Home/End; selection follows focus), segmented radio
    groups (Left/Right wrapping, Home/End) and V3 mode radio cards
    (Left/Right wrapping, Home/End). Focused widgets set an egui
    `EventFilter` focus lock so egui's spatial navigation does not fight the
    roving handler; `roving_step` pure helper + tests. Live-verified on the
    deployed build: Tab → 滚动, Down → 设备, Down → 高级, Up → 设备, Up → 滚动
    with the focus ring following.
- **Version 2.1.2**: workspace/app `2.1.1 → 2.1.2` (`Cargo.toml`,
  `Cargo.lock`), `assets/windows/app.manifest` `2.1.2.0`, VERSIONINFO
  `2.1.2` (`build.rs` test updated), About/footer/`--version`,
  README/NATIVE_REWRITE/CHANGELOG/THIRD-PARTY-NOTICES; README release link
  points at `v2.1.2`.
- **Release build & deploy**: `scripts/build-windows.sh --bin
  smoothscroll-app --locked` produced `dist/smoothscroll-native.exe`
  **9,885,696 B**, SHA-256
  `697ab4130e4211e123090135a0ceda822c3c2f3a858f22e26883a80020befe38`
  (PE `2.1.2`, `--version` → `SmoothScroll 2.1.2 (native Rust)`), deployed
  to `E:\SmoothScrollRust\smoothscroll-native.exe` (same hash). Backups:
  `installed-before-r4-39a2fc45.exe` (v2.1.1 release),
  `installed-before-2.1.2-6d3a72f3.exe` (round-4 working tree),
  `installed-interim-2.1.2-e3c843aa.exe`, `dist-v2.1.1-backup.exe`. The
  running production tray runtime was gracefully stopped via `quit-request`
  (`shutdown complete`), the binary replaced, the installed build
  smoke-tested with a scratch config, then restarted tray-only (`--minimized`)
  on the default config; HKCU Run stayed
  `"E:\SmoothScrollRust\smoothscroll-native.exe"`.
- **Screenshots/evidence**: six README screenshots re-captured from the
  2.1.2 build (footer `v2.1.2`); About 2.1.2 and roving-nav evidence saved
  in `.research/audit-20261224/screenshots/`; probe evidence updated from a
  2.1.2 full run.

### Tests (fifth pass)
- app **171/171** in both thread modes (+1 `roving_step`; new a11y
  key/placeholder assertions in `new_ui_keys_resolve_in_en_and_zh`); core
  **124** + **174/174** oracle; platform **34** Windows / **9** host; probe
  **5** (+1 ignored); fmt/check clean; font coverage **1,500 / 0**;
  `gen-app-ico.py --check` / `setup --check` OK; `git diff --check` clean.
- full `platform_probe` **54/54** + `--pacer-only` **5/5** on the unlocked
  desktop for 2.1.2 (`docs/evidence/platform-probe.log`,
  `pacer-gate-probe.log`); deployed-build GUI smoke (About 2.1.2) and live
  roving-nav keyboard test; all six README screenshots visually checked.

## [2.1.1] - 2026-12-24

Version-stamped release of the 2026-12-24 fixes: the binary, About page,
`--version` output and Windows VERSIONINFO now report `2.1.1`. The re-issued
`v2.1.0` tag already carried the same font/tooling fixes under version `2.1.0`;
`v2.1.0` remains the previous release.

### Changed
- Workspace/app version bumped `2.1.0` → `2.1.1` (Cargo workspace, `Cargo.lock`,
  About page, `--version`, Windows VERSIONINFO, README release link).
- Includes the re-issued `v2.1.0` content: Noto Sans SC Regular/Bold subsets
  cover `占` (U+5360) / `闲` (U+95F2) (`check-font-coverage.py` 0 missing;
  1,458 unique non-ASCII codepoints; 2,965 glyphs / 1,599 cmap codepoints per
  subset), bundled toolchain `rustfmt`/`clippy` with fixed component detection,
  and refreshed toolchain/deploy docs.

### Verification
- Release build **9,649,664 B**, SHA-256
  `39a2fc45ede16aa9a46d4b85961c07ca2affe0bd05f30dfca7a4b0db4133891c`,
  deployed to `E:\SmoothScrollRust\smoothscroll-native.exe` (PID **33104**);
  `--version` → `SmoothScroll 2.1.1 (native Rust)`; Windows `FileVersion` /
  `ProductVersion` `2.1.1`; live startup log shows schema=3 loaded, mouse hook
  installed, pacer start and hotkey `Ctrl+Alt+S`; no panic log; deployed exe
  embeds the updated Noto Sans SC Regular/Bold subsets.
  `cargo fmt --all -- --check` and core clippy (`-D warnings`) are clean; font
  coverage passes; `cargo check -p smoothscroll-app --offline --locked` is clean.
  The previous 2.1.0 re-issue build (SHA-256 `ab661c0a…0585c8`) was backed up at
  `E:\SmoothScrollTest\smoothscroll-native-v2.1.0-reissue-before-2.1.1.exe`.

## [2.1.0] - 2026-12-20

**Re-issued 2026-12-24 (same tag `v2.1.0`):** the bundled Noto Sans SC
Regular/Bold subsets now include `占` (U+5360) and `闲` (U+95F2), the two glyphs
missing from `assets/i18n/extra-zh.json` ("空闲内存占用很低");
`scripts/check-font-coverage.py` passes with 0 missing (1,458 unique non-ASCII
codepoints; 2,965 glyphs / 1,599 cmap codepoints per Noto SC subset). The
subsets are reproducible from `.research/fonts/NotoSansCJKsc-{Regular,Bold}.otf`
and `glyphs.txt` with the command in `docs/NATIVE_REWRITE.md`.

`scripts/setup-windows-build.sh` now detects installed `rustfmt`/`clippy`
components from the toolchain binaries instead of rustup proxy symlinks in
`cargo/bin`; the bundled toolchain now includes both components (`rustfmt
1.11.0`, `clippy 0.1.100`), so `cargo fmt --all -- --check` and `cargo clippy
-p smoothscroll-core --all-targets -- -D warnings` are clean, and
`docs/research/windows-env.md` was refreshed for the cleaned ~1.4 GB cold
toolchain, on-demand `registry/src`, cleaned hello target dirs and removed
scratch `run-hello-windows.sh` references. Release build **9,649,664 B**,
SHA-256 `ab661c0af5911a8edb37bc252a1da4fc49fee86624f96a3c6760f0473f0585c8`
was redeployed to `E:\SmoothScrollRust\smoothscroll-native.exe` (PID **7464**;
`--version` → `SmoothScroll 2.1.0 (native Rust)`; live startup log shows
schema=3 loaded, mouse hook installed, hotkey `Ctrl+Alt+S` registered); the
previous 9,649,152 B build (`fea5885a…fe7d95`) is superseded and backed up at
`E:\SmoothScrollTest\smoothscroll-native-v2.1.0-before-font-fix.exe`. The
GitHub `v2.1.0` release asset was replaced and its tag moved to include this
fix.

Version-stamped release for the native Rust app. The 2.0.0 tag was re-issued
in place after the native-Rust copy cleanup, UIPI hook-liveness fix and
scroll-statistics removal; 2.1.0 is the first release whose binary, About page,
`--version` output and Windows VERSIONINFO all report `2.1.0`.

### Changed
- Workspace/app version bumped `2.0.0` → `2.1.0` (Cargo workspace, About page,
  `--version`, Windows VERSIONINFO, README release link).
- Includes everything in the re-issued `v2.0.0` build: native-Rust UI copy and
  `Mr-ZeLong/SmoothScroll` links, UIPI-aware hook liveness, and removal of the
  scroll-statistics feature (Stats tab, `stats.json`/reset IPC, `DailyStats`,
  locale strings and legacy-file cleanup).
- README screenshots refreshed from the 2.1.0 build (seven-tab sidebar without
  Stats, new badge/subtitle/footer, v2.1.0 version), replacing the old
  `No WebView2`/2.0.0 images.
- `scripts/win-capture.ps1` sets PerMonitorV2 DPI awareness before capturing,
  so the window crop rect and full-screen bitmap share the physical-pixel
  space at 175% scaling.

### Verification
- `cargo fmt --all -- --check` and `cargo check --workspace --all-targets
  --offline --locked` clean; core **98** tests + 174/174 oracle vectors;
  platform **24** Windows / 9 host-pure; app **111/111** both thread modes.
- Two reproducible release builds, **9,649,152 B**, SHA-256
  `fea5885a184e5c12aaf2232907498949494f54b3c6dacf8b9ae3b17669fe7d95`;
  deployed to `E:\SmoothScrollRust\smoothscroll-native.exe`, PID **12364**;
  `--version` → `SmoothScroll 2.1.0 (native Rust)`; release tag `v2.1.0`.

## [2.0.0] - 2026-12-20

Native Rust implementation of the Windows app: a native tray runtime and an
on-demand egui settings UI, packaged as a single portable executable with zero
telemetry. Earlier entries (1.36.0 and below) are the upstream Tauri history.

### Added
- Tray runtime + on-demand egui/glow settings UI child process (same exe,
  `--ui-child`), single-instance activation, tray panel, 14 embedded locales
  and bundled Noto Sans SC + Noto Sans Devanagari + tiny Noto Sans Math /
  Noto Emoji symbol subsets.
- Pure `smoothscroll-core` engine/routing/settings crate, pinned to 98
  unit tests + 174 row-exact oracle vectors from the v1.41 WASM; Physics
  default feel `144 px / 260 ms / accel 4`, whole-notch compatibility output,
  per-app/device/monitor profiles and game/zoom/quick/precise routing.
- Windows platform layer: idle-gated compositor/timer pacer with fallback
  retry, cookie-gated tray messages with random icon id and per-config-dir
  tray class, low-level mouse hook watchdog/liveness detection/slow-callback
  telemetry, event-driven display/session/power refresh, global hotkey,
  UWP/foreground target resolution, `platform_probe` (54 checks).
- Cross-process settings safety: Win32 mutex + `LockFileEx` fallback, JSON
  diff/merge of UI edits onto runtime toggles, write-lock/newer-schema
  protection, corrupt-file backups, atomic saves; 4 MiB × 3 log rotation;
  opt-in `SMOOTHSCROLL_TRACE=1`.
- Install at `E:\SmoothScrollRust\smoothscroll-native.exe` with an explicit
  folder ACL (`SYSTEM` / `Administrators` / user only; `E:\` root itself grants
  `Authenticated Users: Modify`), HKCU Run autostart, path-scoped
  `scripts/uninstall.ps1` (backup-first, `-WhatIf`), `scripts/run-on-windows.sh`
  scratch deploy/report harness, `scripts/win-capture.ps1`.
- Local verification baseline (`cargo fmt --check`, core 98 tests + 174
  vectors + clippy, platform 24 tests (9 pure also on Linux), app 111 tests,
  54-check platform probe)
  and a `v2.0.0` tag (pushed to origin) plus a GitHub Release carrying only
  the portable `smoothscroll-native.exe` (SHA-256 `3dd2230d…08160013`). Builds
  and releases are produced locally.
- Windows PE resources via `crates/smoothscroll-app/build.rs` (windres for
  GNU, auto-detected `rc.exe` for MSVC): multi-size app icon (`app.ico`,
  generated from the RGBA assets by `scripts/gen-app-ico.py`), VERSIONINFO
  (2.0.0, product/file description, original filename) and a manifest
  (`asInvoker`, PerMonitorV2 DPI, `longPathAware`, Windows 7–11
  `supportedOS`).
- Platform primitives + unit tests (`NamedMutex`/`FileLock`/`process_alive`/
  foreground/window activation helpers, plus pure tray/util/apps helpers):
  16 platform unit tests run locally on Windows (9 pure also on Linux);
  `platform_probe` moved to its
  own `smoothscroll-probe` workspace crate (binary name/path unchanged).
- Structural cleanup: neutral `mode.rs` with `EngineMode`/`OutputPolicy` and a
  single `EffectiveConfig::resolve` (routing/engine/tests no longer re-derive
  motion mode/V3/whole-notch/quantum/instant per event); dead
  physics-as-segment model, write-only fields and duplicate resets removed;
  profile overlays/canonical lookups consolidated; frozen
  `tests/fixtures/v1_41_baseline_settings.json` oracle baseline +
  deterministic seeded pending/drain fuzz test. UI pure logic moved to
  `ui/logic.rs` (35 new tests, app total 67) and sync to `ui/sync.rs`.
  No-op touchpad-acceleration slider removed from Devices (persisted
  `touchpad_acceleration_factor` kept for config compatibility; no engine
  consumer).
- Batch-4 P2 completion: event-driven runtime main loop + UI wake events
  (`Local\SmoothScrollMainWake_*` / `...UiWake_*`; idle ~1 wake/s, tray/
  hotkey/UI-save immediate, 150/220 ms polls as fallback); flattened i18n
  maps + cached `Arc<AppSettings>`; core tests extracted to sibling files,
  allocation-free process-list matching, 5-arg `on_wheel` (unused flags arg
  removed), simulator-loop consolidation; platform pure modules
  (`text`/`classify`/`device_key`) host-testable, `apps.rs` split,
  `WakeEvent` primitives; dialogs split into per-dialog modules; reproducible
  PE (`--no-insert-timestamp`/`/Brepro`; identical rebuild hashes);
  `scripts/build-windows.sh` copies `dist/smoothscroll-native.exe` + prints
  SHA-256; `--version` side-effect-free; `config.rs`/`runtime.rs`/`ui/tabs.rs`
  split into submodules. (The landing icon fetch was made hermetic here too,
  then `landing/` itself was removed in the legacy sweep below.)

### Changed
- Default feel is the single Xiaomi-tuned Physics profile; WeChat uses the
  default Physics feel (the native pass-through experiment was reverted).
- User-facing copy describes the native Rust build directly: the About / tray
  badge reads `Native Rust · Single exe` / `原生 Rust · 单文件`, the About body
  describes the native runtime, the Releases button opens this repository, and
  `--version` prints `SmoothScroll 2.0.0 (native Rust)`.
- Effective MSRV is 1.95 (eframe/egui 0.38.1); release profile is fat LTO +
  unwind so `catch_unwind` FFI guards remain effective.
- Runtime main loop blocks on a wake event with computed deadlines: idle
  tray-only ~1 wake/s, UI child ~150 ms; tray/hotkey/second-launch/UI-save
  wake immediately; foreground/monitor resolution only runs while a UI child
  is open; 150 ms file poll and 220 ms UI poll remain as fallbacks.
- Installation stays at the previous `E:\SmoothScrollRust` location (a
  temporary `%LOCALAPPDATA%\Programs\SmoothScroll` relocation was reverted by
  user preference); HKCU Run is reconciled automatically to the current exe.
  `scripts/uninstall.ps1` backs up config before removal.
- App crate no longer depends on the `windows` crate or raw Win32 FFI
  (settings lock, process check and window activation live in the platform
  crate); dead in-process UI event channel/write-only state removed. UI
  saves/dialogs use a 250 ms settings-lock timeout (runtime toggle 300 ms) and
  defer to existing retry/backoff instead of blocking; settings polling is
  non-blocking with two-tick corrupt-file confirmation (no half-write backup
  churn).

### Fixed
- System-wide idle freezes from continuous 160 Hz `DwmFlush` (idle-gated pacer
  with bounded stop).
- Pending-motion edge cases (cold Physics tiny targets, Adaptive segment end,
  cap/drain races), speed-cap floor 600 px/s, whole-notch notch-count
  preservation, physical horizontal reverse, profile overlays, Ctrl
  quick-scroll reachability, `dt=0` baseline.
- Settings lost-update race, stale `ui-runtime.json` / one-shot
  `ui-request.json` cleanup (no replay on reopen), hook silent-drop recovery,
  elevation/UIPI false positives, tray message spoofing, display/session
  refresh changes.
- Idle hook-liveness probe auto-triggered wheel events: while the mouse was
  idle (≥5 s), the runtime injected a net-zero `+1`/`-1` marker wheel pair
  every 30 s. Full-screen video players that map the wheel to volume (e.g.
  Bilibili full screen) reacted with repeated volume OSD/volume adjustments
  with no user input, and any `SendInput` probe reset the Windows idle timer.
  Liveness now compares physical mouse Raw Input activity
  (`raw_mouse_activity_count`, which excludes injected input) with
  `hook_event_count`; a Raw-only tick is confirmed on the next tick before
  reinstalling, and nothing is injected while idle. The diagnostic
  `probe_mouse_hook_alive` (probe/test only; no longer called by the runtime)
  now injects a hook-swallowed same-position marker move and emits no wheel.
- Hook-liveness detection now pauses when the foreground window is elevated
  (UIPI keeps `WH_MOUSE_LL` from receiving input aimed at a higher-integrity
  window while Raw Input and the cursor still move) or its integrity is
  unknown (secure desktop/transition), eliminating false reinstall logs while
  Task Manager / elevated windows have focus. `RawHookTracker` re-baselines
  while paused; +1 test.
### Removed
- Scroll statistics feature removed: the Stats tab, daily `stats.json`
  tracking/reload/reset, its UI strings (all 14 locales), `stats-reset.request`
  IPC, and the core `DailyStats` module. Runtime startup deletes any legacy
  `stats.json`/`stats-reset.request` (also with write-locked settings); core
  tests 101→98, app tests 119→111, `--tab stats` falls back to Scroll.
- Legacy Tauri app/WebView2 data, registry keys, old `softscroll.*` logs and
  `E:\SmoothScrollTest` scratch dirs (backups under
  `config\backups\old-tauri-20261219\`; the old stats backup was also deleted
  with the stats removal).
- Broken scheduled `update-supporters` workflow/scripts/fixtures (README
  markers were removed; the job always failed); the landing `release` trigger
  was dropped.
- Legacy sweep: the upstream Tauri web landing page (`landing/`, 2.7 MB
  Next.js site still downloading the old Tauri installer), all `.github/`
  automation/templates/funding, and the root Node/commitlint tooling
  (`package.json`, `pnpm-lock.yaml`, `commitlint.config.js`; `research/engine/`
  now carries its own `package.json` for ESM). No GitHub CI/release/landing
  automation remains.
- Legacy tray cookie-0 API: `spawn_tray`, `spawn_tray_with_cookie`,
  `signal_existing_instance`, `signal_runtime_quit` and their app fallbacks
  removed; tray messages always use the per-launch cookie + per-config
  instance class. Probe drops the cookie-0 host check (55→54) and checks
  wrong-cookie vs matching-cookie posts.
- Dead persisted fields removed: `touchpad_acceleration_factor` (no consumer
  since the slider was removed; old value dropped from `extra` on load) and
  `profile_switches` (stats-only field, removed with the stats feature).
  `config::drop_legacy_persisted_keys` rewrites old settings once at runtime
  startup and deletes legacy stats files (skipped for `--ui-only`/UI child;
  write-locked settings are left untouched); the 14 locale files lose the
  unused touchpad acceleration strings.
- Batch-A performance pass: Advanced-tab A/B comparison uses cached-input
  equality instead of serializing all settings to JSON every frame, clones
  `SimResult` no longer per frame, coalesces rapid slider edits (~80 ms),
  flushes pending edits/repaints immediately on Play; runtime settings save
  and settings reload now wake the open UI child via its named event, and the
  idle fallback moved from 220 ms to 1 s (idle UI
  measured 0.047 s/6 s → 0.031 s/10 s CPU; hotkey toggle → UI reload ~245 ms
  incl. the 60 ms chord); hook hot path moves `AppTarget` instead of
  cloning it, queries 3 modifier keys instead of 5, reads only the Raw Input
  header (`RID_HEADER`) with a 4 KiB fallback, and moves `motion done` under
  `SMOOTHSCROLL_TRACE=1` (no engine-thread file I/O at burst end in normal
  mode).
- Batch-B performance pass: hook target lookup uses an 800 ms `Arc<AppTarget>`
  cache keyed by root HWND + monitor with root-PID validation
  (`app_under_point_arc`; no per-event String clones), `RouteDecision` no
  longer copies the process name (`WheelJob.target` carries the Arc),
  canonical process keys borrow via `Cow`, and Raw Input device state is
  hook-thread-local with `Arc<str>` keys (`foreground_window_hwnd()` helper
  added). Runtime routing is `RwLock<Arc<AppSettings>>` (Arc built before the
  write lock; hook drops the read lock before routing), UI-open loop cadence
  is 300 ms, `ui-runtime.json` skips serialization when unchanged, and
  foreground resolution is reused for 5 s per unchanged HWND. UI converts 261 call sites
  to `t_ref`, caches monitors (5 s) for Apps/Assign, and refreshes Game Mode
  running-apps / Devices input-devices on background threads (10 s TTL,
  180 ms repaint until populated; dialogs stay synchronous on open).
- Batch-C cleanup: ring-mode segments fold finished inert segments into one
  done accumulator after the normalized-curve ulp residual is flushed
  (long rolling bursts stay O(active window); oracle rows + seeded fuzz +
  1,080-scenario differential harness exact); UWP frame-host roots bypass the
  target/core caches (re-resolve validated child); device state has a
  process-global seed and handle-cache generation (touchpad flag survives
  hook reinstall, stale handle mappings clear on re-enumeration); logging
  moves to a background batched logger (100 ms/16 KiB batches, bounded
  queue, rotation per batch, `flush_log` on exits; normal-mode logs remain
  lifecycle-only); Assign/Excluded dialogs use the background running-apps
  cache with loading hint and stale-while-refresh; Noto Sans Devanagari +
  Noto Sans Math (`↻`) + Noto Emoji (`🎮`) subsets close all non-ASCII
  glyph gaps (`scripts/check-font-coverage.py`: 1,471 codepoints, 0 missing).
  Deliberately retained: synchronous UI settings save (atomic merge/close
  correctness; failure-path only) and font-size consolidation (<1 MB, no
  visual verification while the desktop was locked).

### Known limitations
- WeChat 公众号 list rendering is WeChat's own behaviour.
- Tiny same-frame micro-delta middle rows approximate the WASM oracle (totals
  and first rows exact); hook cold path keeps lightweight lookups; same-user
  tray cookie is not a security boundary; probe/scripts are manual gates, not
  CI jobs.

## [1.36.0] - 2026-10-11

### Added
- add monitor priority explanation and monitor badges
- scope per-app profile assignments to a monitor

### Fixed
- dismiss toasts by clicking them instead of an x button
- resolve app-monitor binding against cursor window monitor
- full SEO audit pass, windows-only truth
- block download CTA on Linux like macOS
## [1.35.1] - 2026-10-08

### Fixed
- skip windows-only examples in cargo test
- re-check macOS permission per retry, gate hook tests in CI
- route non-Windows wheel events through route_wheel_event
- stop forwarding --no-bundle to cargo instead of tauri CLI
- log and retry mouse hook install failures instead of swallowing them
## [1.35.0] - 2026-10-08

### Added
- unify back-to-home navigation across landing pages
- add localized privacy policy pages

### Fixed
- surface hotkey_error on import and debounced saves
- route non-Windows wheel events through route_wheel_event
- stop forwarding --no-bundle to cargo instead of tauri CLI
- stop reporting persisted settings as unsaved when hotkey registration fails
## [1.34.0] - 2026-09-27

### Added
- turn horizontal-wheel and zoom smoothing off by default on update
- route discrete-wheel apps like REAPER to whole-notch output
- classify touchpads by OS marker and delta-magnitude evidence
- default window timing scheduler with legacy kill-switch
- add exactly-conservative window payout model
- add engine timing switch and discrete-wheel app settings
- picker dropdown rows show app icons
- game icons and game picker in Game Mode
- expand FAQ to 31 questions with dedicated faq pages

### Fixed
- reset scroll axes when the timing scheduler changes
- game picker no longer crashes on malformed shortcuts

### Performance
- instant picker icons via disk cache and chunked loading
## [1.33.1] - 2026-09-14

### Fixed
- restore browser scroll behavior
## [1.33.0] - 2026-09-14

### Added
- export settings via native save dialog
- add Buy Me a Coffee donation button
- show total download count
- expand SEO search intent signals

### Fixed
- harden settings and toggle state
- translate remaining hardcoded English strings across all locales
## [1.32.0] - 2026-09-03

### Added
- preserve whole wheel notches
- expose wheel semantic policies
- migrate semantic wheel policies
- emit semantic wheel pulses
- define semantic wheel policies
- define semantic wheel events
- add Buy Me a Coffee donation option
- add explicit Shift + Wheel conversion and wheel compatibility modes

### Changed
- preserve Ctrl, Shift, Alt, and physical horizontal wheel semantics while smoothing
- use native touchpad behavior when touchpad smoothing is disabled

### Fixed
- localize remaining user-facing text
- optimize semantic wheel dispatch and discrete controls
- finalize semantic wheel review corrections
- revalidate horizontal owner before dispatch
- limit game mode to known games
- dispatch captured semantic frames directly
- isolate stale semantic frame failures
- reject stale semantic frame emissions
- validate semantic frames before emission
- share one axis generation store
- keep cross-platform emitters compiling
- gate tauri zoom on isolated platform modifier
- keep zoom pulses on legacy emitters
- apply reverse direction to shift conversion
- capture wheel modifiers at event boundary

## [1.31.0] - 2026-08-31

### Added
- track animation window owner
- expose root window under cursor
- add full scroll sequence reset

### Fixed
- enable animation time by default
- scope unbounded instant output to Windows
- cancel stale animation before emission
- reset animation owner on new window input
- batch oversized instant wheel output
- preserve instant accelerated distance
## [1.30.0] - 2026-08-29

### Added
- add Windows search-intent landing pages

### Fixed
- make scroll animation opt-in
## [1.29.0] - 2026-08-28

### Added
- restore donate section

### Fixed
- pass raw wheel events through over discrete controls
## [1.28.4] - 2026-08-27

### Fixed
- persist scroll preset immediately
- revalidate game mode on wheel input
## [1.28.3] - 2026-08-23

### Fixed
- canonicalize app_profiles keys to match backend
- measure tray panel content before first reveal
- resolve tray profile pill via canonical lookup
## [1.28.2] - 2026-08-20

### Fixed
- preserve browser shift wheel smoothing
## [1.28.1] - 2026-08-20

### Fixed
- scroll horizontally while holding shift
- inject native shifted wheel for horizontal scroll
## [1.28.0] - 2026-08-19

### Added
- strengthen SEO discovery signals

### Fixed
- use explicit Node test entrypoint
- make Node test glob portable
- target horizontal wheel at child window
- remove stale hero scroll scene
- keep smooth scrolling for elevated targets when self is elevated
## [1.27.1] - 2026-08-06

### Fixed
- show all profiles in picker with scrollable popover
## [1.27.0] - 2026-07-29

### Added
- reduce background WebView2 memory

### Fixed
- complete macOS engine and menu bar integration
## [1.26.1] - 2026-07-28

### Added
- replace hero scrub videos with a WebGL ribbon background
- improve GEO and visual polish
- add accessible profile preset affordance
- ProfileEditor gains preset picker row + max_velocity slider
- add profiles.preset + profiles.preset_desc; feat(ui): ScrollProfile type gains max_velocity
- EffectiveSettings.with_profile sources max_velocity from profile
- migrate app_profile keys to canonical form on load
- assign_profile canonicalizes key and wipes alias siblings
- app_profiles_lookup O(1) helper, patch is_excluded + get_profile_for_process
- canonicalize_process_name pure helper
- ScrollProfile.max_velocity field + default + clamp
- integrate profile picker into tray panel
- add tray profile pill and popover
- add tray profile picker i18n and styles
- adjust ForcedUpdateModal layout for 350x280 window
- resize window for update, restore on skip
- add resize_for_update and restore_window_size commands
- implement standalone engine-macos and auto-launch from Swift app
- add --platform, --dry-run, getLatestTag with platform-aware tag filtering
- add --platform flag with parseArgs/readPlatformVersion/writePlatformVersion
- add --linux-deb and --linux-appimage flags
- add OG/Twitter cards, JSON-LD, canonical URLs, security headers
- footer tagline detects OS (Windows/macOS/Linux)
- swap static tray screenshot for interactive TrayPreview
- add Quit state machine (running→quitting→closed→running)
- add Open Settings bounce feedback
- wire Smooth Scrolling toggle + status dot
- add TrayPreview static shell
- add tray-labels mini dictionary (en/vi/zh)
- add tray.css preview styles

### Fixed
- improve WebGL fallback with theme-aware poster and context-loss guards
- restore SEO metadata and structured data
- inject Ctrl+Wheel zoom via SendInput instead of PostMessageW
- restore sticky hero media
- contain hero on narrow screens
- scope docs ignore to repository root
- dismiss operation notifications on click
- compact operation notifications
- preserve profile zoom animation easing
- apply profile zoom settings
- sync selected tray profile immediately
- sync profile assignments from tray
- drain registered profile horizontal scroll
- contain preset popover in editor dialog
- avoid nested modal preset focus trap
- restore preset popover autofocus
- use dialog for preset confirmation
- preserve easing per pending scroll batch
- broadcast profile changes + hide Start-with-OS toggle
- remove deprecated baseUrl from tsconfig, use paths with bundler resolution
- add max_velocity to test mock, ignoreDeprecations for baseUrl
- resolve_active uses app_profiles_lookup, unassign routes through assign_profile
- align profile dropdown style with tray menu items, add heavy shadow
- popover position absolute with dropdown offset
- revert to dropdown popover, add hover-open with delayed close
- open flyout on hover, close when mouse leaves both pill and flyout
- use theme vars for picker CSS, convert to side-flyout portal
- pass ctx/refresh props correctly after hook refactor
- popover positioning, lift shared foreground state, add option hover/focus styles
- use spec-required tray.profile_* i18n keys in picker components
- handle existing tags in release workflows
- profile editor dialog scroll and input clipping
- handle @ prefix in conventional commit parser
- exclude macOS crate from Linux test runs, remove duplicate tests.yml
- disable macOS/Linux releases, ensure Windows is latest
- link to _dispatch_main_q directly to resolve GCD linker error
- link libSystem for GCD functions in event_tap
- replace Quartz modifier flag static externs with const u32 to fix linker errors
- replace Quartz FFI extern static variables with constants to fix standalone link errors
- force framework linking via RUSTFLAGS env var during standalone engine build
- link macOS frameworks via rustc #[link] attributes
- link CoreGraphics unconditionally
- add build.rs to link CoreGraphics and AppKit frameworks
- replace HookDecision::Block with Swallow
- update engine-macos files
- ensure engine-macos compiles correctly with updated dependencies
- fix engine-macos compilation errors
- fix macos workflow file
- bundle Rust engine binary into .app, fix compilation errors (missing import, borrow, active_profile)
- add continue-on-error to macOS upload step (race condition between matrix builds)
- lower DMG size check to 100KB, disable updater for macOS
- disable updater for Linux builds, remove latest-linux.json
- test only core+platform crates on macOS (skip src-tauri pre-existing errors)
- add macros feature to tokio for select! macro
- reset mac/linux to 0.0.1, fix macOS build (test job, debug steps, DMG verify, remove continue-on-error)
- use --profile release-fast CLI flag instead of env var for Linux build
- sync all 14 locales and remove hardcoded English strings
- sync autostart toggle between TrayPanel and Settings page
- full-window takeover + safer restart + indeterminate progress
- revert Windows to default release profile for signing
- add missing direction_sync_enabled to settingsStore test fixture
- use TAURI_BUILD_PROFILE env var instead of --profile flag
- persist settings across restart and remove preset label
- respect HookDecision to swallow original scroll and document macOS stubs
- correct macOS F12 keycode and use kCGKeyboardEventKeycode constant
- emit IPC events as PascalCase to match Swift client
- emit SettingsChanged IPC event to match Swift client
- remove duplicate AppState import in ipc_socket_server
- add client-side cache busting and remove dead vercel config
- remove dot grid spotlight, increase dot size 30%, lazy-load GIFs, add cache headers
- upgrade objc2-app-kit to 0.3 and objc2-foundation to 0.3 for MainThreadMarker support
- upgrade objc2 to 0.6 for correct MainThreadMarker path

### Performance
- speed up release workflow with parallel jobs and release-fast profile
## [1.25.0] - 2026-07-25

### Added
- improve GEO and visual polish

### Fixed
- inject Ctrl+Wheel zoom via SendInput instead of PostMessageW
- restore sticky hero media
- contain hero on narrow screens
- scope docs ignore to repository root
## [1.24.0] - 2026-07-16

### Added
- add accessible profile preset affordance
- ProfileEditor gains preset picker row + max_velocity slider
- add profiles.preset + profiles.preset_desc; feat(ui): ScrollProfile type gains max_velocity
- EffectiveSettings.with_profile sources max_velocity from profile
- migrate app_profile keys to canonical form on load
- assign_profile canonicalizes key and wipes alias siblings
- app_profiles_lookup O(1) helper, patch is_excluded + get_profile_for_process
- canonicalize_process_name pure helper
- ScrollProfile.max_velocity field + default + clamp
- ProfileEditor: Apply preset… popover with overwrite confirmation

### Fixed
- dismiss operation notifications on click
- compact operation notifications
- preserve profile zoom animation easing
- apply profile zoom settings
- sync selected tray profile immediately
- sync profile assignments from tray
- drain registered profile horizontal scroll
- contain preset popover in editor dialog
- avoid nested modal preset focus trap
- restore preset popover autofocus
- use dialog for preset confirmation
- preserve easing per pending scroll batch
- broadcast profile changes + hide Start-with-OS toggle
- remove deprecated baseUrl from tsconfig, use paths with bundler resolution
- add max_velocity to test mock, ignoreDeprecations for baseUrl
- resolve_active uses app_profiles_lookup, unassign routes through assign_profile
- Per-app profile easing and tail-to-head ratio now persist through scroll drain

## [1.23.0] - 2026-07-13

### Added
- integrate profile picker into tray panel
- add tray profile pill and popover
- add tray profile picker i18n and styles

### Fixed
- align profile dropdown style with tray menu items, add heavy shadow
- popover position absolute with dropdown offset
- revert to dropdown popover, add hover-open with delayed close
- open flyout on hover, close when mouse leaves both pill and flyout
- use theme vars for picker CSS, convert to side-flyout portal
- pass ctx/refresh props correctly after hook refactor
- popover positioning, lift shared foreground state, add option hover/focus styles
- use spec-required tray.profile_* i18n keys in picker components
## [1.22.0] - 2026-07-13

### Added
- adjust ForcedUpdateModal layout for 350x280 window
- resize window for update, restore on skip
- add resize_for_update and restore_window_size commands
- implement standalone engine-macos and auto-launch from Swift app
- add --platform, --dry-run, getLatestTag with platform-aware tag filtering
- add --platform flag with parseArgs/readPlatformVersion/writePlatformVersion
- add --linux-deb and --linux-appimage flags
- add OG/Twitter cards, JSON-LD, canonical URLs, security headers
- footer tagline detects OS (Windows/macOS/Linux)
- swap static tray screenshot for interactive TrayPreview
- add Quit state machine (running→quitting→closed→running)
- add Open Settings bounce feedback
- wire Smooth Scrolling toggle + status dot
- add TrayPreview static shell
- add tray-labels mini dictionary (en/vi/zh)
- add tray.css preview styles

### Fixed
- handle existing tags in release workflows
- profile editor dialog scroll and input clipping
- handle @ prefix in conventional commit parser
- exclude macOS crate from Linux test runs, remove duplicate tests.yml
- disable macOS/Linux releases, ensure Windows is latest
- link to _dispatch_main_q directly to resolve GCD linker error
- link libSystem for GCD functions in event_tap
- replace Quartz modifier flag static externs with const u32 to fix linker errors
- replace Quartz FFI extern static variables with constants to fix standalone link errors
- force framework linking via RUSTFLAGS env var during standalone engine build
- link macOS frameworks via rustc #[link] attributes
- link CoreGraphics unconditionally
- add build.rs to link CoreGraphics and AppKit frameworks
- replace HookDecision::Block with Swallow
- update engine-macos files
- ensure engine-macos compiles correctly with updated dependencies
- fix engine-macos compilation errors
- fix macos workflow file
- bundle Rust engine binary into .app, fix compilation errors (missing import, borrow, active_profile)
- add continue-on-error to macOS upload step (race condition between matrix builds)
- lower DMG size check to 100KB, disable updater for macOS
- disable updater for Linux builds, remove latest-linux.json
- test only core+platform crates on macOS (skip src-tauri pre-existing errors)
- add macros feature to tokio for select! macro
- reset mac/linux to 0.0.1, fix macOS build (test job, debug steps, DMG verify, remove continue-on-error)
- use --profile release-fast CLI flag instead of env var for Linux build
- sync all 14 locales and remove hardcoded English strings
- sync autostart toggle between TrayPanel and Settings page
- full-window takeover + safer restart + indeterminate progress
- revert Windows to default release profile for signing
- add missing direction_sync_enabled to settingsStore test fixture
- use TAURI_BUILD_PROFILE env var instead of --profile flag
- persist settings across restart and remove preset label
- respect HookDecision to swallow original scroll and document macOS stubs
- correct macOS F12 keycode and use kCGKeyboardEventKeycode constant
- emit IPC events as PascalCase to match Swift client
- emit SettingsChanged IPC event to match Swift client
- remove duplicate AppState import in ipc_socket_server
- add client-side cache busting and remove dead vercel config
- remove dot grid spotlight, increase dot size 30%, lazy-load GIFs, add cache headers
- upgrade objc2-app-kit to 0.3 and objc2-foundation to 0.3 for MainThreadMarker support
- upgrade objc2 to 0.6 for correct MainThreadMarker path

### Performance
- speed up release workflow with parallel jobs and release-fast profile
## [1.21.0] - 2026-07-13

### Added
- adjust ForcedUpdateModal layout for 350x280 window
- resize window for update, restore on skip
- add resize_for_update and restore_window_size commands
- implement standalone engine-macos and auto-launch from Swift app

### Fixed
- exclude macOS crate from Linux test runs, remove duplicate tests.yml
- disable macOS/Linux releases, ensure Windows is latest
- link to _dispatch_main_q directly to resolve GCD linker error
- link libSystem for GCD functions in event_tap
- replace Quartz modifier flag static externs with const u32 to fix linker errors
- replace Quartz FFI extern static variables with constants to fix standalone link errors
- force framework linking via RUSTFLAGS env var during standalone engine build
- link macOS frameworks via rustc #[link] attributes
- link CoreGraphics unconditionally
- add build.rs to link CoreGraphics and AppKit frameworks
- replace HookDecision::Block with Swallow
- update engine-macos files
- ensure engine-macos compiles correctly with updated dependencies
- fix engine-macos compilation errors
- fix macos workflow file
## [1.1.12] - 2026-07-12

### Fixed
- link to _dispatch_main_q directly to resolve GCD linker error
## [1.1.11] - 2026-07-12

### Fixed
- link libSystem for GCD functions in event_tap
## [1.1.10] - 2026-07-12

### Fixed
- replace Quartz modifier flag static externs with const u32 to fix linker errors
## [1.1.9] - 2026-07-12

### Fixed
- replace Quartz FFI extern static variables with constants to fix standalone link errors
## [1.1.8] - 2026-07-12

### Fixed
- force framework linking via RUSTFLAGS env var during standalone engine build
## [1.1.7] - 2026-07-12

### Fixed
- link macOS frameworks via rustc #[link] attributes
## [1.1.6] - 2026-07-12

### Fixed
- link CoreGraphics unconditionally
## [1.1.5] - 2026-07-12

### Fixed
- add build.rs to link CoreGraphics and AppKit frameworks
## [1.1.4] - 2026-07-12

### Fixed
- replace HookDecision::Block with Swallow
## [1.1.3] - 2026-07-12

### Fixed
- update engine-macos files
## [1.1.2] - 2026-07-12

### Fixed
- ensure engine-macos compiles correctly with updated dependencies
## [1.1.1] - 2026-07-12

### Fixed
- fix engine-macos compilation errors
## [1.20.2] - 2026-07-12

### Fixed
- bundle Rust engine binary into .app, fix compilation errors (missing import, borrow, active_profile)
- add continue-on-error to macOS upload step (race condition between matrix builds)
- lower DMG size check to 100KB, disable updater for macOS
- disable updater for Linux builds, remove latest-linux.json
## [1.20.1] - 2026-07-12

### Fixed
- add macros feature to tokio for select! macro
- reset mac/linux to 0.0.1, fix macOS build (test job, debug steps, DMG verify, remove continue-on-error)
- use --profile release-fast CLI flag instead of env var for Linux build
## [1.20.0] - 2026-07-12

### Added
- add --platform, --dry-run, getLatestTag with platform-aware tag filtering
- add --platform flag with parseArgs/readPlatformVersion/writePlatformVersion
- add --linux-deb and --linux-appimage flags
- add OG/Twitter cards, JSON-LD, canonical URLs, security headers

### Fixed
- sync all 14 locales and remove hardcoded English strings
- sync autostart toggle between TrayPanel and Settings page
- full-window takeover + safer restart + indeterminate progress
## [1.19.5] - 2026-07-11

### Fixed
- revert Windows to default release profile for signing
## [1.19.4] - 2026-07-11

### Fixed
- add missing direction_sync_enabled to settingsStore test fixture
## [1.19.3] - 2026-07-11

### Fixed
- use TAURI_BUILD_PROFILE env var instead of --profile flag
## [1.19.2] - 2026-07-11

### Performance
- speed up release workflow with parallel jobs and release-fast profile
## [1.19.1] - 2026-07-11

### Fixed
- persist settings across restart and remove preset label
## [1.19.0] - 2026-07-11

### Added
- footer tagline detects OS (Windows/macOS/Linux)
- swap static tray screenshot for interactive TrayPreview
- add Quit state machine (running→quitting→closed→running)
- add Open Settings bounce feedback
- wire Smooth Scrolling toggle + status dot
- add TrayPreview static shell
- add tray-labels mini dictionary (en/vi/zh)
- add tray.css preview styles

### Fixed
- respect HookDecision to swallow original scroll and document macOS stubs
- correct macOS F12 keycode and use kCGKeyboardEventKeycode constant
- emit IPC events as PascalCase to match Swift client
- emit SettingsChanged IPC event to match Swift client
- remove duplicate AppState import in ipc_socket_server
- add client-side cache busting and remove dead vercel config
- remove dot grid spotlight, increase dot size 30%, lazy-load GIFs, add cache headers
## [1.18.9] - 2026-07-10

### Fixed
- upgrade objc2-app-kit to 0.3 and objc2-foundation to 0.3 for MainThreadMarker support
## [1.18.8] - 2026-07-10

### Fixed
- upgrade objc2 to 0.6 for correct MainThreadMarker path
## [1.18.7] - 2026-07-10

### Fixed
- use main_thread_marker module for MainThreadMarker in objc2
## [1.18.6] - 2026-07-10

### Fixed
- use full module path for MainThreadMarker in objc2 runtime
## [1.18.5] - 2026-07-10

### Fixed
- restore correct MainThreadMarker path under objc2::runtime
## [1.18.4] - 2026-07-10

### Fixed
- use root path for MainThreadMarker in macOS display query
## [1.18.3] - 2026-07-10

### Fixed
- correct MainThreadMarker path and HotkeyRegistry callbacks visibility
## [1.18.2] - 2026-07-10

### Fixed
- fix macOS compilation errors and hotkey privacy issues
## [1.18.1] - 2026-07-10

### Fixed
- correct xlib imports and XRRGetScreenInfo arguments
- fix compilation errors in linux refresh rate and wayland process query
- run build-wasm using bash in test-typescript job
- run build-wasm.sh using bash instead of sh
- fix tests.yml compilation steps and requirements
- install linux system dependencies and fail fast on test error
## [1.18.0] - 2026-07-10

### Added
- add automated tests on every push with optimized build
- implement GNOME and KDE reduce motion detection
- implement Wayland process query for KDE
- improve Wayland hotkey warning
- implement XRR refresh rate detection
- add X11 session warning

### Fixed
- loading states, error fallbacks, i18n fixes, and SEO metadata
## [1.17.0] - 2026-07-10

### Added
- remove [lang] route segments, use client-side i18n
- remove [lang] route segments, use client-side i18n
- update Navigation, LangSwitcher, Footer for client-side i18n
- use useLanguage hook in homepage
- wrap app with LanguageProvider in layout
- add LanguageContext and Provider for client-side i18n
- pass comingSoonLabel to DownloadButtonWin in Hero
- add comingSoonLabel badge to DownloadButtonWin
- add LogoWall static grid component
- show GitHub icon on mobile with text label on larger screens
- add background dot pattern toggle
- add scroll-to-top button
- allow multi-expand and add Expand/Collapse all
- honor reduced-motion and hover-pause for marquee
- distinct aria-labels for header and footer GitHub links
- add visible focus outline for keyboard nav
- use aria-describedby for disabled tab tooltips
- announce copy state via aria-live region
- convert LangSwitcher to click-toggle for touch + ARIA menu
- add skip-to-content link
- add global prefers-reduced-motion guard
- set html lang attribute per locale

### Changed
- restore output export for CI compatibility

### Fixed
- make Hero, FinalCTA, and Install CTAs OS-aware
- add OS detection to Install component
- remove skip-to-content link from Navigation
- button badge styling and add Navigation to how-it-works
- strip basePath from pathname before locale routing
- add root page for English at / (no /en/ redirect)
- render disabled button as single line
- add trailing slash to how-it-works link
- disable download button on macOS/Linux with Beta label
- show OS-specific download button with Beta badge
- remove basePath from localePath to avoid double prefix
- add basePath prefix to assets and routes
- locale routing, theme toggle, hero centering
- add missing og-image.png to prevent 404 on rendered HTML
- use BASE_PATH env var instead of hardcoded '/SmoothScroll'
- replace em-dashes with hyphens in default metadata titles
- replace em-dash with hyphen in SAMPLE_LINES title
- replace em-dashes with hyphens in fallback values (5 instances)
- replace em-dashes with hyphens in all 3 locale files (111 instances)
- use 100dvh for mobile viewport stability, dedupe text-7xl
- allow file-path code to wrap on small viewports
- remove opacity-60 from LogoWall cells, add page-load waits
- collapse sections cleanly at 320/390/768 viewports
- darken light --destructive to 5.79:1 for AA body text
- cap H1 at text-7xl for less aggressive scaling
- use GripHorizontal icon for dot pattern toggle (DotsHorizontal missing in lucide-react)
- honor prefers-reduced-motion in BackgroundDotGrid
- bump dark mode muted-foreground to AA contrast
- add color transition for dark mode toggle

### Performance
- preload critical hero image
- skip WebM conversion (ffmpeg unavailable)
- bundle brand SVGs locally, remove Iconify CDN dependency
## [1.16.0] - 2026-07-08

### Added
- Windows-first conversion pitch and tray polish

### Fixed
- remove UTF-8 BOM from zh.json
## [1.15.0] - 2026-07-08

### Added
- auto-fit panel width to content

### Fixed
- allow Windows tray panel to grow to 480px wide
- auto-fit Windows tray panel width to label content
- wrap CurrentAppCard in tray-section for consistent layout
- align CurrentAppCard with MenuItem layout
- per-app toggle cannot re-enable after disabling
## [1.14.1] - 2026-07-07

### Fixed
- gate stats module behind cfg(not(wasm32)) to fix WASM build
## [1.14.0] - 2026-07-07

### Added
- per-monitor scroll profiles and UWP force-enable toggle
- per-monitor scroll profiles and UWP force-enable toggle
- scroll analytics dashboard — daily stats with top apps and peak velocity
- add winget package auto-update workflow
- display refresh rate sync — engine frame rate matches primary monitor
- velocity-based scroll acceleration replaces step-based

### Fixed
- add missing translation keys for monitor profiles, force enable, max velocity, and presets
- add preset selection label, hide stats tab, add presets.currently i18n key
- address code review findings — parking_lot Mutex, clone-before-IO, wire record_velocity, fix ScrollProfile schema
- add max_velocity to mock profile in settingsStore test

### Performance
- add edge-case benchmarks — direction change, multi-axis, idle recovery, burst, easing
- game mode — skip EnumWindows when foreground PID unchanged
## [1.13.0] - 2026-07-07

### Added
- remove Start minimized, Excluded Apps, and Open Log menu items from tray panel
- implement per-version highlights in WhatsNewModal using CHANGELOG.md
- add 'Show release notes' button
- auto-pull highlights from bundled CHANGELOG.md
- add pure markdown changelog parser with tests
- native UI theming + platform bugfixes
- show beta warning for Linux and macOS users
- add Linux support to download page
- implement Wayland support design and detailed implementation plan
- add Wayland support via evdev+uinput
- wire direction sync in SettingsStore
- add direction sync IPC protocol types
- wire direction_sync_enabled handlers to AppState
- implement MacosMouseHook using CGEventTap
- add AppDelegate with graceful shutdown
- add MenuBarController with NSStatusItem and NSPopover
- add SmoothScrollPopover with connection status UI
- add SettingsStore with rollback and mutation guard
- add ScrollPreset enum
- add ReconnectionManager with AsyncStream reconnect
- implement IPCClient actor with DispatchQueue I/O
- add SocketIO wrapper for POSIX I/O on DispatchQueue
- add JSON-RPC protocol types and AppSettingsResponse
- add SocketPath constant with defensive path resolution
- add quit handler with watch channel to exit Tauri app
- wire IpcServer into Tauri app, skip tray icon
- add ipc_socket_path() using directories crate
- limit Linux UI to essential features
- adapt frontend for Linux platform
- add Linux platform types in app crate
- add complete Linux X11 platform implementation
- convert hardcoded px values to rem for responsive scaling
- responsive root font-size with clamp for large displays
- add Sentry crash reporting for frontend and backend
- implement is_target_elevated() with UAC detection
- add is_target_elevated() to ProcessQuery trait
- add IntegrityLevel enum

### Fixed
- resolve evdev Option unwrapping and unused import warnings
- handle CRLF line endings in CHANGELOG.md parser
- route cleanupNativeDisabledApps through store action for in-memory sync
- ensure post-cleanup saveNow overrides stale debounced persist
- cleanup stale native-app __disabled__ entries on toggle OFF
- give sidebar items proper spacing and active state
- show correct download label for Linux users
- make wayland module pub for cross-crate access
- add platform status command and permission error UI
- improve touchpad detection and remove duplicate settings
- change BUS_USB from u32 to u16 to match uinput_user_dev struct
- fix type mismatches in evdev ioctl and event handling
- fix ioctl macro invocation for nix 0.29
- fix 73 build errors in smoothscroll_platform for Wayland support
- fix Linux upload paths to match Cargo workspace target dir
- add TAURI_SIGNING_PRIVATE_KEY to Linux build env
- fix XI_RawButtonPress mask bit position overflow
- fix mouse_hook.rs XEvent cookie access for x11 crate
- fix 21 pre-existing Linux x11/xlib compilation errors
- fix Linux x11 module paths + macOS DMG race condition
- pass scrollEnabled as param to avoid @MainActor property access
- move notification observer to AppDelegate to avoid Sendable capture issue
- add @MainActor to MenuBarController for SettingsStore access
- resolve 8 Swift compilation errors
- break loop on write_all error in handle_client
- return error on save_settings deserialization failure
- persist preset and signal engine in set_preset handler
- reset engine to default when scroll disabled
- change IpcEvent serialization to camelCase without tag wrapper
- add missing closing brace in handle_client event arm
- remove unused IS_LINUX import in Settings.tsx
- Drop impl compile error + Cargo.toml description
- move suppression flag inside Mutex guard + fix CSS comment
- address Linux X11 code review findings
- remove font-size transition, vw scaling is naturally smooth
- hardcode base path for before/after GIF assets
- SEO accessibility fixes and hydration bug
- migrate legacy SoftScroll config path on first load
- move elevated check before should_lookup_processes gate
- auto-bypass smooth scroll for elevated (admin) targets
- set CONFIGURATION_BUILD_DIR for xcodebuild, add DMG error diagnostics
## [1.12.0] - 2026-07-07

### Added
- implement per-version highlights in WhatsNewModal using CHANGELOG.md
- add 'Show release notes' button
- auto-pull highlights from bundled CHANGELOG.md
- add pure markdown changelog parser with tests

### Fixed
- handle CRLF line endings in CHANGELOG.md parser
- route cleanupNativeDisabledApps through store action for in-memory sync
- ensure post-cleanup saveNow overrides stale debounced persist
- cleanup stale native-app __disabled__ entries on toggle OFF
- give sidebar items proper spacing and active state
## [1.11.0] - 2026-07-03

### Added
- native UI theming + platform bugfixes
- show beta warning for Linux and macOS users
- add Linux support to download page

### Fixed
- show correct download label for Linux users
## [1.10.7] - 2026-06-22

### Fixed
- make wayland module pub for cross-crate access
## [1.10.6] - 2026-06-22

### Fixed
- add platform status command and permission error UI
## [1.10.5] - 2026-06-21

### Fixed
- improve touchpad detection and remove duplicate settings
## [1.10.4] - 2026-06-21

### Fixed
- change BUS_USB from u32 to u16 to match uinput_user_dev struct
## [1.10.3] - 2026-06-21

### Fixed
- fix type mismatches in evdev ioctl and event handling
## [1.10.2] - 2026-06-21

### Fixed
- fix ioctl macro invocation for nix 0.29
## [1.10.1] - 2026-06-21

### Fixed
- fix 73 build errors in smoothscroll_platform for Wayland support
## [1.10.0] - 2026-06-21

### Added
- implement Wayland support design and detailed implementation plan
## [1.9.0] - 2026-06-21

### Added
- add Wayland support via evdev+uinput
- wire direction sync in SettingsStore
- add direction sync IPC protocol types
- wire direction_sync_enabled handlers to AppState
- implement MacosMouseHook using CGEventTap
## [1.8.10] - 2026-06-21

### Fixed
- fix Linux upload paths to match Cargo workspace target dir
## [1.8.9] - 2026-06-21

### Fixed
- add TAURI_SIGNING_PRIVATE_KEY to Linux build env
## [1.8.8] - 2026-06-21

### Fixed
- fix XI_RawButtonPress mask bit position overflow
## [1.8.7] - 2026-06-21

### Fixed
- fix mouse_hook.rs XEvent cookie access for x11 crate
## [1.8.6] - 2026-06-21

### Fixed
- fix 21 pre-existing Linux x11/xlib compilation errors
## [1.8.5] - 2026-06-21

### Fixed
- fix Linux x11 module paths + macOS DMG race condition
## [1.8.4] - 2026-06-21

### Fixed
- pass scrollEnabled as param to avoid @MainActor property access
## [1.8.3] - 2026-06-21

### Fixed
- move notification observer to AppDelegate to avoid Sendable capture issue
## [1.8.2] - 2026-06-21

### Fixed
- add @MainActor to MenuBarController for SettingsStore access
## [1.8.1] - 2026-06-21

### Fixed
- resolve 8 Swift compilation errors
## [1.8.0] - 2026-06-21

### Added
- add AppDelegate with graceful shutdown
- add MenuBarController with NSStatusItem and NSPopover
- add SmoothScrollPopover with connection status UI
- add SettingsStore with rollback and mutation guard
- add ScrollPreset enum
- add ReconnectionManager with AsyncStream reconnect
- implement IPCClient actor with DispatchQueue I/O
- add SocketIO wrapper for POSIX I/O on DispatchQueue
- add JSON-RPC protocol types and AppSettingsResponse
- add SocketPath constant with defensive path resolution
- add quit handler with watch channel to exit Tauri app
- wire IpcServer into Tauri app, skip tray icon
- add ipc_socket_path() using directories crate

### Fixed
- break loop on write_all error in handle_client
- return error on save_settings deserialization failure
- persist preset and signal engine in set_preset handler
- reset engine to default when scroll disabled
- change IpcEvent serialization to camelCase without tag wrapper
- add missing closing brace in handle_client event arm
## [1.7.0] - 2026-06-21

### Added
- limit Linux UI to essential features
- adapt frontend for Linux platform
- add Linux platform types in app crate
- add complete Linux X11 platform implementation
- convert hardcoded px values to rem for responsive scaling
- responsive root font-size with clamp for large displays

### Fixed
- remove unused IS_LINUX import in Settings.tsx
- Drop impl compile error + Cargo.toml description
- move suppression flag inside Mutex guard + fix CSS comment
- address Linux X11 code review findings
- remove font-size transition, vw scaling is naturally smooth
## [1.6.0] - 2026-06-19

### Added
- add Sentry crash reporting for frontend and backend

### Fixed
- hardcode base path for before/after GIF assets
- SEO accessibility fixes and hydration bug
## [1.5.1] - 2026-06-12

### Fixed
- migrate legacy SoftScroll config path on first load
## [1.5.0] - 2026-06-12

### Added
- implement is_target_elevated() with UAC detection
- add is_target_elevated() to ProcessQuery trait
- add IntegrityLevel enum

### Fixed
- move elevated check before should_lookup_processes gate
- auto-bypass smooth scroll for elevated (admin) targets
## [1.4.16] - 2026-06-01

### Fixed
- set CONFIGURATION_BUILD_DIR for xcodebuild, add DMG error diagnostics
## [1.4.15] - 2026-06-01

### Fixed
- update IPCClient buffer type for improved data handling
## [1.4.14] - 2026-06-01

### Fixed
- make menubar buildable on Xcode 15.4 (macOS 14.5 SDK)
## [1.4.13] - 2026-06-01

### Fixed
- rewrite IPCClient with BSD socket APIs for macOS 14.5 compatibility
## [1.4.12] - 2026-06-01

### Fixed
- add macos/** to auto-release trigger paths
- bump deployment target to macOS 15.0 and fix SettingsStore usage
## [1.4.11] - 2026-06-01

### Fixed
- map x64 to x86_64 for xcodebuild -arch flag
## [1.4.10] - 2026-06-01

### Fixed
- chain swift build commands with && (each run: line is separate shell)
## [1.4.9] - 2026-06-01

### Fixed
- correct xcodegen path after unzip (xcodegen/bin/ not XcodeGen-2.45.0/bin/)
## [1.4.8] - 2026-06-01

### Fixed
- pin xcodegen project format to xcode15_3
## [1.4.7] - 2026-06-01

### Fixed
- pin xcodegen to v2.42.0 to match Xcode 15.4
## [1.4.6] - 2026-06-01

### Fixed
- define CFTypeRef as *mut c_void to match CFMachPortRef
## [1.4.5] - 2026-06-01

### Fixed
- resolve core-foundation-sys version conflict
## [1.4.4] - 2026-06-01

### Fixed
- add guard job to prevent recursive workflow re-trigger
## [1.4.3] - 2026-06-01

### Fixed
- fix all 12 compile errors from CI - name conflicts, type mismatches, OnceLock Sync, CFDictionary API
## [1.4.2] - 2026-06-01

### Fixed
- smoothscroll-platform -> smoothscroll_platform in build-macos job
## [1.4.1] - 2026-06-01

### Fixed
- smoothscroll-core -> smoothscroll_core in build-macos job
## [1.4.0] - 2026-05-31

### Added
- complete Swift menu bar app (AppDelegate, views, MenuBarController, IPC, Settings)
- IPC client and settings store
- SwiftUI popover views
- MenuBarController with NSStatusItem and NSPopover
- Swift app entry point and AppDelegate
- add XcodeGen project scaffold
- add Swift menu bar app scaffold (XcodeGen, views, IPC)
- add IPC socket server for Swift communication
- implement is_trusted + wire platform bundle with ZoomEmitter
- implement wheel emitter with CGEvent posting
- add CGEventTap scroll interception
- wire platform bundle with ZoomEmitter
- is_trusted accessibility check
- wheel emitter CGEvent emission
- CGEventTap scroll interception

### Fixed
- resolve tokio version conflict by removing macros feature (provided by tauri)
- dispatch crate version 2 -> 0.2
- address review findings - CFRunLoop pump, FFI types, allocator types, unwrap fixes, memory safety
## [1.3.1] - 2026-05-31

### Fixed
- update behavioral guidelines and enhance settings synchronization
## [1.3.0] - 2026-05-31

### Added
- introduce auto-disable feature for Windows apps with native smooth scrolling
## [1.2.1] - 2026-05-31

### Fixed
- prevent multiple tray icons via single-instance
- align pnpm versions across all workflows and package.json files
## [1.2.0] - 2026-05-29

### Added
- add smooth zoom settings UI with 14-locale i18n
- emit zoom events from engine thread
- wire ZoomEmitter into AppState
- implement ZoomEmitter for Windows via PostMessageW+MK_CONTROL
- add ZoomEmitter trait
- add ZoomAxis to SmoothScrollEngine with routing logic
- add smooth_zoom settings fields
- block macOS downloads, show Coming Soon for macOS users

### Fixed
- handle zoom field in EngineOutput destructure
- add zoom_emitter to Platform struct, implement ZoomEmitter for macos stub
## [1.1.0] - 2026-05-23

### Added
- open main settings on double-left-click

### Fixed
- drop FrameworkId fallback that suppressed keyboard smooth scroll
## [1.0.3] - 2026-05-23

### Fixed
- broaden Chromium framework check and add Custom control handling
## [1.0.2] - 2026-05-23

### Fixed
- treat non-Chromium Document controls as editable text input
## [1.0.1] - 2026-05-23

### Fixed
- drop -- separator so tauri CLI receives --target on macOS
## [1.0.0] - 2026-05-23

### Added
- First production release. Adopts SemVer 2.0.0 + Conventional Commits 1.0.0 + Keep a Changelog 1.1.0.
- Cross-platform smooth scrolling for Windows (stable channel) and macOS (beta channel).
- Settings UI with themes, i18n (en, vi, zh, plus more).
- Auto-updater integration (Windows).
- UIA-based text input detection on Windows.
- Tray panel + main window UX.

### Changed
- Version jumps from 0.1.38 → 1.0.0 to signal stability.
- Automated release workflow now derives bump level from Conventional Commits.

### Known Issues
- macOS builds unsigned (no Apple Developer ID yet). Users must allow via Gatekeeper.
- macOS auto-update disabled in beta channel until code-signing is set up.

## [0.1.0] - 2026-05-16

### Added (M8 — Hardening + Installer)

- Rolling daily logs with 7-day retention via `tracing-appender` — Windows at `%APPDATA%/SoftScrollNext/logs/`, macOS at `~/Library/Logs/SoftScrollNext/`
- `app_version` and `open_log_dir` Tauri commands + AboutSection UI
- Deterministic drop order for OS handles via Tauri-managed `OwnedHandles` state (no orphan processes on Exit)
- Pre-build kill-running-instance (`taskkill` / `pkill`) to avoid file locks
- NSIS installer (per-user, 3 languages: en/vi/zh) + WiX MSI bundle config
- DMG + .app bundle config (unsigned, minimum macOS 12.0)
- AboutSection with version, homepage link, and "Open log folder" button

### Added (M7 — macOS Port)

- macOS `MouseHook` via `CGEventTap` on a dedicated `CFRunLoop` thread
- macOS `WheelEmitter` via `CGEventCreateScrollWheelEvent2` + `CGEventPost`
- macOS `ProcessQuery` via `CGWindowList` + `NSWorkspace`
- macOS `Autostart` via `~/Library/LaunchAgents/com.softscroll.next.plist` + `launchctl`
- macOS `Hotkey` via Carbon `RegisterEventHotKey`
- First-run Accessibility permission gate with auto-detection polling
- Bundle config: minimum macOS 12, `NSAccessibilityUsageDescription` in `Info.plist`

### Known issues for 0.1.0

- Toggling "Global hotkey" requires a restart to take effect
- Tray menu localization picks up at launch, not at runtime

### Added (M6 — Hotkey + Autostart + i18n)

- Windows global hotkey Ctrl+Alt+S via `RegisterHotKey` on a dedicated message-pump thread
- HKCU\Run autostart with quoted exe path
- React i18next with three locales (en, vi, zh)
- Settings UI sections: Behavior (hotkey/autostart/start-minimized) + Language (picker)
- Window close button hides instead of exiting; tray Exit fully quits
- Tray menu labels localized at app launch; "Open Settings" menu item

### Added (M5 — App Exclusion List)

- Windows `ProcessQuery` impl (100ms TTL + HWND-change cache)
- `EnumWindows` walker for the picker dialog
- Tauri commands: `list_running_processes`, `add_excluded_app`, `remove_excluded_app`
- React UI: ExcludedAppsSection + AddAppDialog with picker + manual entry

### Added (M4 — Horizontal + Shift + Reverse)

- Native `WM_MOUSEHWHEEL` smoothing path
- Shift+wheel→horizontal conversion gated by `shift_key_horizontal`
- Reverse-wheel-direction toggle (applies to both axes)

### Added (M3 — Settings UI)

- Real `AppSettings::clamp` with full unit tests (12 tests)
- Tauri commands: `get_settings`, `save_settings`
- React + shadcn settings UI: enable header, scrolling section, appearance section, direction section
- Settings persistence at `%APPDATA%/SoftScrollNext/settings.json` (Windows)

### Added (M2 — Vertical Scroll Smooth, Windows)

- Real easing math (Linear, CubicOut, QuinticOut, ExponentialOut) with 9 unit tests
- Real `SmoothScrollEngine` with per-axis state, acceleration ramp, fractional accumulator
- Windows `WH_MOUSE_LL` hook on a dedicated message-pump thread
- Windows `SendInput`-based wheel emitter
- 60fps modifier sampler + 120fps engine thread
- `timeBeginPeriod(1)` RAII guard
- Tray icon with Enable toggle and Exit

## [0.1.0] - 2026-05-14

### Added

- **Milestone 1: Workspace Skeleton** — Initial project scaffold:
  - `tauri/Cargo.toml` workspace with three members: `crates/core`, `crates/platform`, `src-tauri`
  - `crates/core/` — pure scroll engine logic, settings model, easing math. OS-agnostic.
  - `crates/platform/` — OS-specific traits with `#[cfg(windows)]` and `#[cfg(target_os = "macos")]` gated stubs for M1
  - `src-tauri/` — Tauri 2 app binary (Windows + macOS)
  - `src/` — React 18 + TypeScript + Vite 6 + Tailwind CSS + shadcn/ui frontend skeleton
  - MSI and NSIS installers built successfully
