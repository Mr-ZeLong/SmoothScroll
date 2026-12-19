# SmoothScroll — Native Rust rewrite (v2.0.0)

A Windows-only, WebView2-free rewrite of [SmoothScroll](https://github.com/quangtruong2003/SmoothScroll)
as a local open-source desktop tool. This fork contains only the Windows app:
there is no website, web frontend, CI/release automation or auto-updater. The
Tauri/WebView2 shell and its JS frontend are replaced by
a native Rust tray runtime (Win32 low-level mouse hook, `SendInput` wheel
emission, tray icon, global hotkey, high-resolution/compositor pacing) and an
on-demand `egui`/`eframe` settings UI. The v1.41 on-disk settings format and
the Engine V3 motion engine is preserved.

> 中文简介：这是把原 Tauri + WebView2 版本用纯 Rust 重写的 Windows 版本。
> 后台只保留一个约 12 MB 的托盘运行时（不再常驻 WebView2），设置窗口和托盘面板
> 在需要时才启动独立子进程，关闭即退出并释放内存。原有设置（`%APPDATA%` 下的
> 配置文件）直接兼容；Engine V3 的 Pulse / Physics / Adaptive、精度、反向取消、
> 档位节奏、甩动惯性、合成器节拍、安全模式以及 A/B 对比都保留在「高级」页。
> 快速开始里的预设风格已移除，只保留一套调好的默认手感（Physics 物理引擎 /
> 144 px / 260 ms / 1 px 细粒度，跟手且连续丝滑），旧预设与旧默认配置会自动迁移一次。
> 详见 [docs/NATIVE_REWRITE.md](docs/NATIVE_REWRITE.md)。

| | Resident memory |
|---|---|
| Old v1.41 Tauri + WebView2 (measured) | **~116 MB WS always** (38.7 MB main + ~77 MB WebView2 family) |
| New native runtime, tray-only | **~12 MB WS / 2.3 MB private**, no WebView2, no window created |
| New native runtime + settings open | runtime stays 11.9 MB + UI child ~103 MB WS (only while open) |
| After closing settings | back to **~12 MB WS**; the UI child process exits and all UI/GL memory is reclaimed |

## Highlights

- **Native Windows runtime** — Win32 `WH_MOUSE_LL` hook + Raw Input device
  tracking, atomic `SendInput` wheel injection with a self-event marker,
  `Shell_NotifyIcon` tray icon, `RegisterHotKey` global hotkey, timer /
  `DwmFlush` pacer that is **idle-gated** (no `DwmFlush` or timer wakeups at
  all while no motion is active) with a bounded 2 s stop, per-process
  `WM_MOUSEWHEEL` target resolution, and a fast path that skips target/device
  work for our own injected frames.
- **Lazy UI child process** — settings and the tray quick panel are rendered by
  an `egui`/`eframe` (glow) child process spawned on demand and reaped when
  closed. The runtime and UI exchange settings and status through atomic JSON
  files, so there is no IPC server and no window in the background process.
- **All eight settings tabs** — Scroll, Devices, Advanced (incl. Engine V3 and
  A/B comparison), Apps (profiles, monitor profiles, per-app / per-app+monitor
  assignments, legacy exclusion lists), Game mode, Behavior (hotkey recorder,
  modifier passthrough, quick/precise scroll, reduce motion, theme, 14
  languages, autostart, backup/restore), Stats, About; plus onboarding wizard
  and the tray panel.
- **One tuned default feel, no presets** — Quick-start style cards and preset
  pickers were removed. The single built-in feel is the **Physics engine at
  1 px (Fine) precision**: `144 px / 260 ms / acceleration_max 4`, horizontal
  smoothing and compositor pacing on. A notch is spread over ~35 frames at
  160 Hz (7 px max per frame), and each new notch retargets the running state
  instead of restarting an ease-out, so continuous scrolling ramps smoothly
  with no per-notch "segment" reset; 50 % at ~69 ms and settle at ~231 ms. It
  keeps the Xiaomi/HyperOS-like immediacy without a long floating glide.
  Existing presets and the first (Legacy 190 ms) default migrate once; custom
  settings are preserved. See
  [docs/research/xiaomi-feel.md](docs/research/xiaomi-feel.md).
- **v1.41 config compatibility** — same `%APPDATA%\SmoothScroll\SmoothScroll\config`
  layout, schema v3, unknown fields preserved, corrupt-file backup + write
  lock, newer-schema read-only lock, atomic unique-temp saves, daily stats,
  and a size-rotated log (4 MiB × 3). Per-wheel tracing is opt-in via
  `SMOOTHSCROLL_TRACE=1`; `motion done`/lifecycle lines stay on.
- **Reliability hardening (2026-12-19 audit)** — found and fixed the idle
  `DwmFlush` system-freeze cause plus edge bugs: Adaptive/Physics states that
  could leave motion pending forever, Physics ignoring `< 1` speed/scale
  factors, missing per-frame clamp, profile direction/horizontal overlays,
  unreachable Ctrl quick-scroll, UI child counted as a target app, settings
  save races/backoff, stats reset from the UI child, and more. A second pass
  added a cross-process settings lock + diff/merge (no more lost
  runtime-vs-UI updates), cookie-gated tray messages, hook health watchdog /
  silent-drop reinstall, lock/unlock + display-refresh refresh, timer→
  compositor retry, per-wheel trace opt-in, log rotation, stats live refresh,
  a user-profile install path with user-only ACL, old-Tauri cleanup, and an
  uninstaller (`scripts/uninstall.ps1`). A third pass closed the remaining
  edges: settings `LockFileEx` fallback + multi-thread contention stress,
  hook liveness detection + slow-callback telemetry, random tray
  icon id + per-config-dir tray window class, event-driven display/session/
  power notifications, whole-notch rolling notch-count preservation (no
  acceleration amplification), end-to-end tested run/uninstall scripts, and
  live-verified stats refresh + hotkey-change-only re-registration. A fourth
  pass was structural cleanup: a single resolved `EngineMode`/`OutputPolicy`
  (no per-event re-derivation/clone), dead physics-as-segment/write-only state
  removed, routing overlays/canonical lookups consolidated, a frozen v1.41
  oracle fixture + seeded pending/drain fuzz test, UI pure logic/sync split
  into `ui/logic.rs`/`ui/sync.rs` with 35 new tests, the probe moved to its
  own `smoothscroll-probe` crate, and the no-op touchpad-acceleration slider
  removed (persisted setting kept for config compat). A fifth pass completed
  the P2 list: event-driven main loop / UI wake events (idle ~1 wake/s,
  tray/hotkey/UI-save wake immediately; 150–220 ms file polls stayed as
  fallback), flattened i18n maps + cached `Arc<AppSettings>` (no per-frame
  lookup/JSON walk or settings clone), stats file I/O in `config` (core stats
  pure), core tests extracted to sibling files + alloc-free process-list
  matching + `on_wheel` flags removed, pure platform modules that also test
  on Linux, `apps.rs` split, dialog/tab/config/runtime module splits,
  side-effect-free `--version`, reproducible PE timestamps, and
  `scripts/build-windows.sh` copying `dist/smoothscroll-native.exe` + SHA-256.
  A final legacy sweep removed the upstream Tauri `landing/` site, all
  `.github/` automation/templates and the root Node/commitlint tooling
  (`research/engine/` keeps its own ESM manifest), pruned the cookie-0 tray
  wrappers (the probe now only tests the cookie+instance API, 54 checks),
  deleted the dead `touchpad_acceleration_factor` / `profile_switches`
  fields (old configs are migrated once at startup), and dropped the unused
  touchpad-acceleration locale strings. A performance pass (batch A) removed
  the Advanced tab's per-frame A/B JSON serialization and `SimResult` clones
  (cached-input equality, 80 ms drag coalescing, immediate Play repaint),
  made runtime settings/stats saves wake the UI child (idle fallback poll
  220 ms → 1 s; measured idle UI CPU 0.78% → 0.31% of a core, hotkey toggle →
  UI reload ~245 ms incl. chord), and trimmed the hook hot path (AppTarget
  move instead of clone, 3 modifier keys, `RID_HEADER` raw-input fast path
  with 4 KiB fallback, 1 s day-check throttle, cached stats keys, `motion
  done` moved under `SMOOTHSCROLL_TRACE=1`).
  A performance batch B followed: the hook path caches the resolved
  `AppTarget` as an `Arc` (800 ms TTL + root-PID validation; no per-event
  String clones), moves the target into the engine job (no `process_name`
  copy in `RouteDecision`), uses `Cow` canonical process keys, thread-local
  Raw Input device state with `Arc<str>` keys; runtime routing is
  `RwLock<Arc<AppSettings>>` (writers swap an Arc, reader drops the lock
  before routing), the UI-open runtime cadence is 300 ms, snapshots/stats
  skip serialization/cloning when unchanged (stats revision counter), and
  foreground resolution is short-circuited when the HWND is unchanged (5 s
  TTL). UI adds cached monitors (5 s TTL), background-thread running-app /
  input-device refresh (10 s TTL, first paint not blocked), and 261
  `t_ref` call sites. A final cleanup batch (C) bounds ring-mode segment
  growth by folding finished inert segments into one done-accumulator (oracle
  rows and seeded fuzz remain exact), bypasses the target cache for UWP
  frame-host roots, seeds thread-local device state across hook reinstalls
  and invalidates the handle cache on device re-enumeration, moves
  Assign/Excluded running-app lists onto the background cache, batches log
  writes on a background logger thread with exit flushes, and closes the
  Hindi/Devanagari + `↻`/`🎮` glyph gaps with OFL subsets (font coverage
  script: 1,471 unique non-ASCII codepoints, 0 missing). Final 2.0.0 fix
  (2026-12-20): the idle hook liveness probe used to inject a net-zero
  `+1`/`-1` wheel pair every 30 s while the mouse was idle; full-screen video
  players that map the wheel to volume (e.g. Bilibili full screen) reacted
  with repeated volume OSD/adjustments, and any `SendInput` probe also reset
  the Windows idle timer. It is replaced by a no-injection detector that
  compares physical mouse Raw Input activity with `hook_event_count` (a
  Raw-only tick is confirmed on the next tick before reinstalling), so nothing
  is injected while idle; the diagnostic probe helper now uses a hook-swallowed
  same-position marker move and emits no wheel. Remaining
  known risks are documented
  in
  [docs/research/audit-2026-12-19.md](docs/research/audit-2026-12-19.md).
- **Engine V3** — Legacy/Pulse/Physics/Adaptive motion modes, Fine/Legacy/V3
  precision, responsive reversal, coast brake, detent cadence, flick momentum,
  compositor/VSync pacing, safety mode (`suspend_v3_motion`), high-res
  soft-knee/stop grace, max output speed cap, whole-notch output, instant
  (reduce-motion / animation-time-disabled) mode, horizontal axis, non-linear
  acceleration; A/B simulation panel compares reference vs candidate on
  single/rolling/reversal/flick scenarios. Targets/totals match the real
  Engine V3 WASM on **all 174 golden vectors**: 70 normal-input vectors and
  104 high-resolution-input (kind=1) vectors. The high-res WASM path is real;
  the shipped wrapper only hardcodes the input-kind byte to 0, and
  `SMOOTHSCROLL_HIGHRES=1` in `research/engine/oracle.js` patches that byte to
  1 so the same oracle measures soft-knee, stop-grace, screen-span, high-res
  legacy decay and adaptive/physics drains. Single-detent and multi-event
  Physics/Adaptive/flick traces, q=12 chunk timing, reversals, the flick
  trigger, `max_speed_px_s` rate budgets + 45 ms drain tails, the legacy/Pulse
  ring quantizer, and the high-res paths are **row-for-row exact on all 174
  vectors** (totals 174/174, traces 174/174 — see
  [docs/evidence/oracle-vector-report.md](docs/evidence/oracle-vector-report.md)).
- **14 locales** — English, 简体中文, Tiếng Việt, Français, Deutsch, हिन्दी,
  Bahasa Indonesia, Italiano, 日本語, 한국어, Português (Brasil), Español,
  Türkçe, Русский — with bundled Noto Sans SC subsets for CJK, Noto Sans
  Devanagari for Hindi, and tiny Noto Sans Math / Noto Emoji symbol subsets
  (Devices `↻`, Game Mode `🎮`), plus native-only
  translations for the new V3/tray/onboarding/backup strings (Chinese included).

## Screenshots (Windows, 175 % scaling, migrated v1.41 settings)

| Scroll | Engine V3 | A/B comparison |
|---|---|---|
| ![Scroll](docs/screenshots/settings-scroll-zh.png) | ![Engine V3](docs/screenshots/engine-v3-zh.png) | ![A/B](docs/screenshots/ab-compare-zh.png) |

| Tray quick panel | Apps | Onboarding (fresh install) |
|---|---|---|
| ![Tray](docs/screenshots/tray-panel-zh.png) | ![Apps](docs/screenshots/apps-zh.png) | ![Onboarding](docs/screenshots/onboarding-en.png) |

## Install / upgrade

Prebuilt release: download the single portable `smoothscroll-native.exe` from
[GitHub Releases](https://github.com/Mr-ZeLong/SmoothScroll/releases/tag/v2.0.0)
(Windows 10/11 x64; SHA-256 is in the release notes). There is no installer,
no CI/auto-publish and no auto-updater: releases are built locally in WSL with
the bundled toolchain, and the executable imports only stock Windows system
DLLs — the `.exe` is all you need. No installer/UAC prompt is needed.

1. Exit SmoothScroll from its tray menu.
2. Copy `smoothscroll-native.exe` to `E:\SmoothScrollRust\smoothscroll-native.exe`
   (the current deployment location; any per-user folder also works, e.g.
   `%LOCALAPPDATA%\Programs\SmoothScroll`) and run it. `E:\` root grants
   `Authenticated Users: Modify`, so the `E:\SmoothScrollRust` folder itself is
   ACL-restricted to `SYSTEM`, `Administrators` and the user. On the default
   config directory the runtime reconciles
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SmoothScroll` to the
   current exe; `--config-dir` scratch runs never touch autostart.
3. Uninstall: `pwsh -NoProfile -File scripts\uninstall.ps1 -WhatIf` first, then
   run without `-WhatIf`. The script stops only processes matching the exact
   exe path, backs the config directory up to a sibling
   `uninstall-backup-<timestamp>` folder, removes the config + HKCU Run value,
   and optionally removes the binary (`-RemoveBinary`); `-KeepConfig` /
   `-KeepAutostart` are available.

The upgrader keeps `settings.json`/`stats.json` in
`%APPDATA%\SmoothScroll\SmoothScroll\config`; config schema is forwarded
compatible (newer-schema files are opened read-only until supported).

## Build & run

Cross-build from WSL2 (Ubuntu) with the bundled toolchain (see
[docs/research/windows-env.md](docs/research/windows-env.md)):

```bash
source scripts/windows-env.sh
scripts/build-windows.sh   # release build -> target/.../smoothscroll-app.exe + dist/smoothscroll-native.exe (sha256 printed)
# 101 unit tests + 174 golden vectors (Linux host):
env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-core --locked
cargo test -p smoothscroll-platform --lib --locked            # 24 platform tests (Windows; 9 pure also on Linux)
cargo test -p smoothscroll-app --locked                       # 118 app unit tests (run on Windows)
scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe --keep
```

`scripts/build-windows.sh` wraps the release build, copies the app to
`dist/smoothscroll-native.exe` and prints its SHA-256. GNU and MSVC links use
`--no-insert-timestamp` / `/Brepro` so rebuilding the same tree yields
identical bytes (verified: two consecutive fat-LTO builds matched).

Or on Windows with any Rust toolchain: `cargo build --release --locked`.
Cargo emits `smoothscroll-app.exe`; copy it to the install path as
`smoothscroll-native.exe` (the deployed copy in `dist/` is just a convenience;
`dist/` is gitignored). Effective MSRV is **1.95** (driven by eframe/egui
0.38.1); the bundled toolchain is pinned to 1.100.1 by
`scripts/setup-windows-build.sh`.

No GitHub CI/release workflow is used. Local verification:
`cargo fmt --all -- --check`; `env -u CARGO_BUILD_TARGET cargo test -p
smoothscroll-core --locked`; `cargo test -p smoothscroll-platform --lib
--locked` (24; `env -u CARGO_BUILD_TARGET` runs the 9 pure tests on the host);
`cargo test -p smoothscroll-app --locked` (118); `cargo clippy -p
smoothscroll-core --all-targets --locked -- -D warnings`. The platform probe
(`cargo run --release -p smoothscroll-probe --bin platform_probe`) and the
scripts in `scripts/` are manual gates: they need an unlocked desktop / running
runtime.

The executable embeds an app icon (`assets/icons/app.ico`, regenerated from
the raw RGBA assets with `scripts/gen-app-ico.py`), VERSIONINFO (2.0.0) and a
manifest (`asInvoker`, PerMonitorV2 DPI, `longPathAware`, Windows 7–11
`supportedOS`). `crates/smoothscroll-app/build.rs` compiles them with
`windres` (GNU cross build; uses the `gcc-posix` preprocessor) or `rc.exe`
(MSVC, auto-detected from the Windows SDK); if neither is found the build
warns and links without resources.

The config directory defaults to `%APPDATA%\SmoothScroll\SmoothScroll\config`
and can be overridden with `--config-dir <path>`. Useful flags: `--minimized`,
`--show-settings`, `--tray-panel`, `--ui-only` (UI preview without runtime),
`--tab <id>`, `--scroll <px>`, `--allow-injected`, `--topmost`,
`--no-auto-close`, `--no-single-instance`, `--version`.

## Documentation

- **[docs/NATIVE_REWRITE.md](docs/NATIVE_REWRITE.md)** — architecture, memory
  measurements, feature coverage, motion-engine fidelity vs the WASM oracle,
  routing, config compatibility, verification results, limitations.
- [docs/research/app-spec.md](docs/research/app-spec.md) — extracted v1.41
  frontend/backend/UI specification.
- [docs/research/engine-v3.md](docs/research/engine-v3.md) — measured Engine V3
  formulas, traces and open questions; oracle + 70 normal and 104 high-res
  golden vectors in [research/engine/](research/engine/).
- [docs/research/xiaomi-feel.md](docs/research/xiaomi-feel.md) — Xiaomi/HyperOS
  scroll-feel research, Android-vs-iOS momentum evidence, and why the single
  default is `144 px / 260 ms / Physics / Fine / accel 4`.
- [docs/evidence/platform-probe.log](docs/evidence/platform-probe.log) — 54/54
  platform self-test checks (release build on Windows 11, desktop unlocked,
  runtime stopped; includes tray cookie, hook activity/reinstall, pacer
  fallback retry, slow-double-click, diagnostic same-position-move hook
  liveness roundtrip (no wheel emitted) + slow-callback
  telemetry, random tray icon id, tray instance-class isolation and
  display/power notification checks).
- [docs/research/audit-2026-12-19.md](docs/research/audit-2026-12-19.md) —
  full project hazard audit: root cause of the system-wide freeze, fixed
  findings, and remaining known risks; pacer/live evidence in
  [docs/evidence/pacer-gate-probe.log](docs/evidence/pacer-gate-probe.log) and
  `docs/evidence/audit-*.log`.
- [docs/research/design-review-2026-12-19.md](docs/research/design-review-2026-12-19.md) —
  forward-looking design/architecture/tech-stack review: CI, MSRV, panic
  guards, idle work, IPC cadence, core mode single-source-of-truth, UI
  modularisation, manifest/release truth, and a "keep/don't change" list.

## Upstream project

SmoothScroll was originally created by Nguyễn Quang Trường as a Tauri desktop
app: [quangtruong2003/SmoothScroll](https://github.com/quangtruong2003/SmoothScroll)
· [smoothscroll.top](https://smoothscroll.top/) · [releases](https://github.com/quangtruong2003/SmoothScroll/releases).
This repository is a personal native Rust rewrite; it is not affiliated with
the upstream releases. The upstream project's website belongs to its original
author and is not part of this repository; the upstream Tauri web landing page
and its GitHub automation were removed from this fork (not maintained or
deployed). This fork is only the desktop tool; the native changelog
(`CHANGELOG.md`) and research notes are kept for reference.
License:
FSL-1.1-Apache-2.0 (see [LICENSE](LICENSE)); bundled Noto Sans SC, Noto Sans
Devanagari, Noto Sans Math and Noto Emoji subsets are SIL OFL 1.1 (see
`assets/fonts/LICENSE-*.txt`).
