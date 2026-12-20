# SmoothScroll

Native Rust smooth-scrolling for Windows 10/11 (x64). A single portable `.exe`:
no WebView2/Tauri, no installer, no telemetry.

> 中文简介：纯 Rust 重写的 Windows 平滑滚动工具（Windows 10/11 x64），单文件 exe，
> 无 WebView2/Tauri、无遥测。托盘常驻约 12 MB，设置窗口按需启动、关闭即退出；
> 兼容已有配置并自动迁移。

## Features

- **Engine V3** — Physics default feel (`144 px / 260 ms / 1 px`), plus Legacy /
  Pulse / Adaptive, flick momentum, coast brake, detent cadence, smooth zoom,
  quick/precise scroll and horizontal scrolling. Matches the v1.41 WASM engine
  on all 174 golden vectors, including per-step traces.
- **Per-app control** — per-app, per-device and per-monitor profiles; excluded
  apps; Game Mode; modifier passthrough; A/B simulator.
- **Lightweight runtime** — Win32 low-level mouse hook + Raw Input, idle-gated
  compositor/timer pacing, tray-only working set ~12 MB (private ~2.3 MB).
  Settings and the tray panel run in an on-demand `egui` child process that
  exits when closed.
- **Complete UI** — eight settings tabs, onboarding, tray panel, 14 languages
  (bundled CJK/Devanagari/symbol fonts), daily stats, backup/restore.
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

## Install

Download the single portable `smoothscroll-native.exe` from
[GitHub Releases](https://github.com/Mr-ZeLong/SmoothScroll/releases/tag/v2.0.0).
Windows 10/11 x64 only; no installer, UAC prompt or admin rights are needed.

1. Run the exe — it starts in the tray. Open settings/tray panel from the tray
   icon or the default hotkey `Ctrl+Alt+S`.
2. Settings/stats live in `%APPDATA%\SmoothScroll\SmoothScroll\config`;
   `--config-dir <dir>` runs with a scratch config and never touches autostart.
   With the default config, `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SmoothScroll`
   is reconciled to the current exe path.
3. Upgrade: exit from the tray and replace the exe (no auto-updater).
   Uninstall: `pwsh -NoProfile -File scripts\uninstall.ps1 -WhatIf`, then run
   without `-WhatIf` (optional `-RemoveBinary`, `-KeepConfig`, `-KeepAutostart`).

The exe is not code-signed, so SmartScreen may show "Windows protected your PC":
choose **More info → Run anyway** after checking the SHA-256 in the release notes.

Useful flags: `--config-dir <dir>`, `--minimized`, `--show-settings`,
`--tray-panel`, `--version`.

## Build & test

Cross-built from WSL2 (Ubuntu) with the bundled toolchain — see
[docs/research/windows-env.md](docs/research/windows-env.md):

```bash
source scripts/windows-env.sh
scripts/build-windows.sh   # -> target/.../smoothscroll-app.exe + dist/smoothscroll-native.exe (SHA-256 printed)

env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-core --locked   # 101 tests + 174 oracle vectors
cargo test -p smoothscroll-platform --lib --locked                  # 24 tests
cargo test -p smoothscroll-app --locked                             # 118 tests
cargo build --release -p smoothscroll-probe                         # platform_probe: 54 self-checks
```

No GitHub CI is used. The tree is `cargo fmt`-clean and `smoothscroll-core`
passes `clippy -D warnings`. MSRV is 1.95 (eframe/egui 0.38.1); the bundled
toolchain is pinned to 1.100.1. Rebuilds are reproducible (identical hashes).

## Documentation

- [docs/NATIVE_REWRITE.md](docs/NATIVE_REWRITE.md) — architecture, feature
  coverage, verification results, known limitations.
- [docs/research/audit-2026-12-19.md](docs/research/audit-2026-12-19.md) —
  hazard audit, fixes, and remaining known risks.
- [docs/research/engine-v3.md](docs/research/engine-v3.md) and
  [research/engine/](research/engine/) — Engine V3 formulas, WASM oracle and
  golden vectors.
- [docs/research/xiaomi-feel.md](docs/research/xiaomi-feel.md) — why the
  default feel is `144 px / 260 ms / Physics / Fine / accel 4`.
- [docs/evidence/platform-probe.log](docs/evidence/platform-probe.log) —
  platform self-test output (54/54).

## License

FSL-1.1-Apache-2.0 (see [LICENSE](LICENSE)); bundled Noto Sans SC, Noto Sans
Devanagari, Noto Sans Math and Noto Emoji subsets are SIL OFL 1.1 (see
`assets/fonts/LICENSE-*.txt`).
