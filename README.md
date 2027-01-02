# SmoothScroll

Native Rust smooth-scrolling for Windows 10/11 (x64), packaged as a single
portable `.exe` with zero telemetry.

> 中文简介：纯 Rust 实现的 Windows 平滑滚动工具（Windows 10/11 x64），单文件 exe、
> 零遥测。托盘常驻约 12 MB，设置窗口按需启动、关闭即退出；
> 兼容已有配置并自动迁移。

## Features

- **Engine V3** — Apple/iOS-style inertial Physics default feel
  (`120 px / 400 ms / 1 px`, ~2× fast-spin acceleration, flick momentum), plus
  Legacy / Pulse / Adaptive, coast brake, detent cadence, smooth zoom,
  quick/precise scroll and horizontal scrolling. Matches the v1.41 WASM engine
  on all 174 golden vectors, including per-step traces.
- **Per-app control** — per-app, per-device and per-monitor profiles; excluded
  apps; Game Mode; modifier passthrough; A/B simulator.
- **Explorer-aware smoothing** — File Explorer classic folder views scroll via
  UI Automation `ScrollPattern.SetScrollPercent` on a dedicated worker thread
  with latest-wins accumulation, avoiding the shell's whole-notch wheel
  accumulation without blocking the 160 Hz engine; other panes and apps keep
  the normal wheel path.
- **Lightweight runtime** — Win32 low-level mouse hook + Raw Input, idle-gated
  compositor/timer pacing, tray-only working set ~12 MB (private ~2.3 MB).
  Settings and the tray panel run in an on-demand `egui` child process that
  exits when closed.
- **Complete UI** — seven settings tabs, onboarding, tray panel, 14 languages
  (including the Engine V3 page; bundled CJK/Devanagari/symbol fonts),
  backup/restore, modal dialogs, keyboard/AccessKit-labelled controls.
- **Portable & compatible** — one exe using only stock Windows DLLs; config in
  `%APPDATA%\SmoothScroll\SmoothScroll\config` (auto-migrates old settings);
  autostart via `HKCU\...\Run`; optional `scripts/uninstall.ps1`.

## Screenshots

| Scroll | Engine V3 | Apps |
|---|---|---|
| ![Scroll](docs/screenshots/settings-scroll-zh.png) | ![Engine V3](docs/screenshots/engine-v3-zh.png) | ![Apps](docs/screenshots/apps-zh.png) |

| Tray panel | A/B comparison | Onboarding |
|---|---|---|
| ![Tray](docs/screenshots/tray-panel-zh.png) | ![A/B](docs/screenshots/ab-compare-zh.png) | ![Onboarding](docs/screenshots/onboarding-en.png) |

*Screenshots were captured from the v2.1.2 build on a native Windows 11
desktop (Chinese UI; onboarding shown in English). They are illustrative:
v2.1.5 includes UI fixes (high-contrast palette, responsive dialogs/rows,
keyboard focus rings, toast accessibility, localized runtime-profile label),
v2.1.6 changed File Explorer scrolling, v2.1.7 changed scrolling feel, and
v2.1.8 refines the Apple-style feel and moves Explorer UI Automation calls to
a worker thread, so the current build can differ in detail from these
captures.*

## Install

Download the single portable `smoothscroll-native.exe` from
[GitHub Releases](https://github.com/Mr-ZeLong/SmoothScroll/releases/tag/v2.1.8).
Windows 10/11 x64 only; download and run it with standard user rights.

1. Run the exe — it starts in the tray. Open settings/tray panel from the tray
   icon or the default hotkey `Ctrl+Alt+S`.
2. Settings and logs live in `%APPDATA%\SmoothScroll\SmoothScroll\config`;
   `--config-dir <dir>` runs with a scratch config and never touches autostart.
   With the default config, `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SmoothScroll`
   is reconciled to the current exe path.
3. Upgrade: exit from the tray and replace the exe.
   Uninstall (built-in Windows PowerShell 5.1 or PowerShell 7): run
   `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\uninstall.ps1 -WhatIf`
   (or `pwsh ...` with the same arguments), then run it without `-WhatIf`.
   It asks for confirmation; add `-Yes` for non-interactive use (works through
   `-File` in both shells). PowerShell 7 also accepts `-Confirm:$false`;
   Windows PowerShell 5.1's `-File` cannot bind that switch, so on 5.1 use
   `-Yes` or
   `powershell -NoProfile -ExecutionPolicy Bypass -Command "& 'scripts\uninstall.ps1' -Confirm:$false"`.
   Optional: `-RemoveBinary`, `-KeepConfig`, `-KeepAutostart`.
   `-RemoveBinary` only deletes `smoothscroll-native.exe` / `smoothscroll-app.exe`
   (pass `-ForceRemoveBinary` for any other file name); the config backup is
   verified by file list + size + SHA-256 before the config or Run value is
   removed, and system/user-profile directories are refused. The HKCU Run value
   is only removed when it points at the same exe being uninstalled (the Run
   entry itself, or an explicit `-ExePath` that matches it); uninstalling a
   portable/scratch copy with `-ExePath` keeps an installed app's Run value by
   default (`-KeepAutostart` is the explicit form; `-ForceRunValue` overrides).

The exe is not code-signed, so SmartScreen may show "Windows protected your PC":
choose **More info → Run anyway** after checking the SHA-256 in the release notes.

Useful flags: `--help`, `--config-dir <dir>`, `--minimized`, `--show-settings`,
`--tray-panel`, `--tab <id>`, `--scroll <px>`, `--topmost`, `--version`.
A second launch while SmoothScroll is already running forwards `--tab`,
`--tray-panel`, `--scroll`, `--topmost` and `--no-auto-close` to the running
instance / open settings window. Unknown flags and missing option values exit
with code 2 instead of silently falling back to defaults.

## Build & test

Cross-built from WSL2 (Ubuntu) with the bundled toolchain — see
[docs/research/windows-env.md](docs/research/windows-env.md):

```bash
source scripts/windows-env.sh
scripts/build-windows.sh   # -> target/.../smoothscroll-app.exe + dist/smoothscroll-native.exe (SHA-256 printed)

env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-core --locked   # 157 tests + 174 oracle vectors + 5 property tests
cargo test -p smoothscroll-platform --lib --locked                  # 86 tests (19 host-pure too)
cargo test -p smoothscroll-probe --locked                           # 11 probe tests (+1 ignored live helper)
cargo test -p smoothscroll-app --locked                             # 292 unit + 16 build-support tests
python3 scripts/check-font-coverage.py                              # 1,500 codepoints / 0 missing
python3 scripts/gen-app-ico.py --check                              # app.ico matches RGBA assets
cargo build --release -p smoothscroll-probe                         # platform_probe: 63 self-checks
```

`v2.1.8` is the current release (see `CHANGELOG.md`): the refined
Apple/iOS-style inertial scroll default (style v6, Physics
`120/400/20/2.5` + flick momentum) and the worker-thread Explorer UI
Automation path are included in `dist/smoothscroll-native.exe`, the GitHub
release asset and the installed build.

Builds and releases are produced locally. `scripts/verify.sh` runs the
full local gate: `cargo fmt --check`, core + workspace `clippy -D warnings`,
package tests, font/ico checks, probe unit tests and a workspace Windows-target
`cargo check`. `scripts/release-check.sh` verifies version/hash/evidence
consistency before publishing (`Cargo.toml`/`Cargo.lock`/manifest/`--version`/
CHANGELOG/`dist`/evidence), and regression harnesses live under `scripts/tests/`.

The tree is `cargo fmt`-clean and the workspace passes `clippy -D warnings`.
Declared MSRV is 1.95 (the effective floor from eframe/egui 0.38.1). It was
verified with rustc/cargo 1.95.0 on the 2.1.3 tree (`cargo check --workspace
--all-targets --target x86_64-pc-windows-gnu` and a release build of
`smoothscroll-app`) and has not been re-run for 2.1.6; regular builds use the
pinned 1.100.1 toolchain. The bootstrap pins rustup-init 1.29.4 and the six
MinGW `.deb` SHA-256s in `scripts/toolchain.lock`; changed upstream artefacts
fail loudly instead of silently installing different binaries. Rebuilds are
reproducible (identical hashes). `scripts/clean-scratch.sh` (dry-run by default;
`--yes` to delete) cleans disposable local `.research/` scratch before
archiving/sharing the workspace and prints the currently kept directories
(toolchain/fonts/engine, `audit-*` evidence and `release-*` backups).

## Documentation

- [docs/NATIVE_REWRITE.md](docs/NATIVE_REWRITE.md) — architecture, feature
  coverage, verification results, known limitations.
- [docs/research/audit-2026-12-19.md](docs/research/audit-2026-12-19.md) —
  hazard audit, fixes, and remaining known risks.
- [docs/research/audit-2026-12-24.md](docs/research/audit-2026-12-24.md) —
  second full scan (post-v2.1.1) plus the follow-up hardening rounds: findings,
  working-tree fixes and remaining known risks.
- [docs/research/engine-v3.md](docs/research/engine-v3.md) and
  [research/engine/](research/engine/) — Engine V3 formulas, WASM oracle and
  golden vectors.
- [docs/research/xiaomi-feel.md](docs/research/xiaomi-feel.md) — why the
  default feel is `120 px / 400 ms / Physics / Fine / accel 2.5` with flick
  momentum (style v6, Apple/iOS-like inertial glide).
- [docs/evidence/platform-probe.log](docs/evidence/platform-probe.log) —
  platform self-test output (63/63 full run on an unlocked desktop with the
  production runtime stopped, v2.1.8; redacted) and
  [pacer-gate-probe.log](docs/evidence/pacer-gate-probe.log) (`--pacer-only`
  8/8 on v2.1.8, live-safe). The probe's `--redact` option produces such
  privacy-safe logs directly (exe paths, foreground/under-cursor/running apps,
  input devices, monitor geometry/DPI, cursor positions and tray rects).

## License

FSL-1.1-Apache-2.0 (see [LICENSE](LICENSE)); this repository's native Rust
rewrite is Copyright 2026 Mr-ZeLong and contributors, derived from the
original SmoothScroll by Nguyen Quang Truong — see [NOTICE](NOTICE) and
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). Bundled Noto Sans SC, Noto
Sans Devanagari, Noto Sans Math and Noto Emoji subsets are SIL OFL 1.1 (see
`assets/fonts/LICENSE-*.txt`). The executable also embeds egui's default fonts
— Ubuntu-Light (Ubuntu Font Licence 1.0), Hack (MIT + Bitstream Vera) and
egui-icons (MIT) — and links egui/eframe/winit (MIT OR Apache-2.0; winit
Apache-2.0); see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for
attributions and full licence texts.
