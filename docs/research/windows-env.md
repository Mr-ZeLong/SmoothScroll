# Windows build & run environment for the SmoothScroll Rust rewrite

> Paths are anonymized for portability: `$HOME` is the WSL user's home directory, `<user>` is the Windows account name, and `<repo>` is this checkout. Substitute your own values when running commands.


**Status: verified working, 2026-12-18 23:35 CST (Asia/Shanghai).**
Everything below was executed on this machine (WSL2 Ubuntu 24.04 → Windows 11 desktop).
Owner: `env-smith` (shared task `task-3`). Write scope: `.research/env/`, `scripts/`,
`docs/research/windows-env.md`. The repo-root `Cargo.toml`, `crates/*` and the
installed SmoothScroll app at `E:\SmoothScroll` were **not** modified.

> **2026-12-24 update:** regenerable caches and scratch artifacts were cleaned
> (cargo `registry/src` is now extracted on demand from the `.crate` cache; Rust
> docs/share, old screenshots, wabt and raw WAT were removed) and `rustfmt`/`clippy`
> were added to the bundled toolchain. Figures marked "current" reflect this state;
> the 2026-12-18 verification results below are otherwise unchanged.

---

## 1. TL;DR — build the real app now

```bash
cd $HOME/projects/SmoothScroll
source scripts/windows-env.sh          # sets RUSTUP_HOME/CARGO_HOME/PATH/linker + CARGO_BUILD_TARGET
cargo build --release                  # cross-compiles x86_64-pc-windows-gnu (no --target needed)
# -> target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe
```

* Equivalent explicit form: `cargo build --release --target x86_64-pc-windows-gnu`
  (works even without sourcing the env script **if** you have the linker env/config —
  the env script is the supported way; see §5).
* Convenience wrapper: `scripts/build-windows.sh [cargo args...]` =
  `source scripts/windows-env.sh && cargo build --release "$@"`.
* Iteration: `cargo check` (no link, fastest) and `cargo build` (debug) also cross-build
  to `x86_64-pc-windows-gnu` while `CARGO_BUILD_TARGET` is set.
* The toolchain lives at **`.research/env/toolchain/`** (inside the workspace,
  nothing in `$HOME`). It is already installed; `scripts/setup-windows-build.sh --check`
  verifies it and `scripts/setup-windows-build.sh` reinstalls it idempotently.
* A clean release build of the eframe hello app is **~1.5–2 min** on the 8-core
  machine (glow 1m39s / wgpu 1m41s, measured with a cold target dir); incremental
  rebuilds after source edits are ~1 s. eframe is **not** too heavy — no alternative
  GUI stack is needed.
* For the GUI: **glow** (OpenGL) and **wgpu** (DX12) both render correctly on this
  desktop. **Recommendation: glow** — 126 MB vs 347 MB working set, smaller exe,
  lighter dependency graph. Add `features = ["glow", "default_fonts"]` (already in
  `crates/smoothscroll-app/Cargo.toml`) and load a CJK font explicitly (see §8.3).

---

## 2. Environment snapshot (facts)

| Item | Value |
|---|---|
| WSL | WSL2, Ubuntu 24.04 (noble), 8 cores, 15 GiB RAM, ext4 `/` with ~780 GB free |
| Permissions | **No sudo password**, no admin on Windows; `unprivileged_userns` not needed. Agent sandbox: writes only inside the workspace (+ ephemeral `/tmp`, `/dev/shm`); `$HOME` and `/mnt/c`, `/mnt/e` are read-only to Linux processes. |
| Windows | 11 Insider Preview (Chinese), user `<user>`, real interactive desktop session |
| Display | 3840×2160 @ 175 % scaling (physical); single primary monitor, work area 3840×2076 |
| GPU | Intel Arc 130T (integrated), driver 32.0.101.9261; CPU Core Ultra 5 225H |
| Network | works via proxy `127.0.0.1:7897` (env vars already set: `https_proxy`, `http_proxy`, `all_proxy`); `archive.ubuntu.com`, GitHub, crates.io, static.rust-lang.org reachable |
| Windows tools | `pwsh` 7.6.11 (`$HOME/.local/bin/win/pwsh`), `winget` 1.30, PowerShell 5.1, `node`; **no Rust, no Visual Studio / MSVC Build Tools, no admin** |
| Installed SmoothScroll | Native build: `E:\SmoothScrollRust\smoothscroll-native.exe` (config in `%APPDATA%\SmoothScroll\SmoothScroll\config`). The old v1.41 Tauri build lived in `E:\SmoothScroll` with process `smoothscroll-app` — **never kill by exe name** (see §9.4). Do not write to either folder. |
| Scratch deploy dir | `E:\SmoothScrollTest\` (created for this work); WSL view `/mnt/e/SmoothScrollTest/` is read-only (readable) |
| `/tmp` caveat | In this agent sandbox `/tmp` is **per-invocation** (a directory created in one bash call is gone in the next). Keep persistent scratch under `.research/env/tmp/` or the workspace, and never install the toolchain in `/tmp`. |

`rustc --version`: **1.100.1 (20ddd0171 2026-11-25)** · `cargo 1.100.1 (3acc79c0c 2026-11-05)` ·
`rustup 1.29.4 (373310ae7 2026-12-15)`.

---

## 3. Toolchain layout

Root: **`$ROOT = $HOME/projects/SmoothScroll/.research/env/toolchain`**
(≈1.4 GB current, cold; cargo `registry/src` is extracted on demand by builds).
Override with `SMOOTHSCROLL_TOOLCHAIN_ROOT` if you copy it elsewhere.

```
.research/env/toolchain/
├── rustup/                              # RUSTUP_HOME
│   └── toolchains/stable-x86_64-unknown-linux-gnu/
│       └── lib/rustlib/{x86_64-unknown-linux-gnu,x86_64-pc-windows-gnu}/   # host + Windows std
├── cargo/                               # CARGO_HOME (shared crate cache + rustup proxies)
│   ├── bin/{cargo,rustc,rustup,rustfmt,clippy,...}
│   └── registry/                        # crate cache (69 MB .crate + index); src/ extracted on demand
├── mingw-linux/                         # Linux ELF MinGW-w64 cross toolchain (the linker)
│   └── usr/bin/x86_64-w64-mingw32-gcc-posix   # GCC 13.2.0-posix  (also -ld, -ar, -dlltool, -windres, -objdump, -nm)
│       usr/bin/x86_64-w64-mingw32-ld          # GNU ld 2.41.90
│       usr/x86_64-w64-mingw32/{include,lib}/  # mingw-w64 11.0.1 headers + CRT + import libs
│       usr/lib/gcc/x86_64-w64-mingw32/13-posix/
├── winlibs/mingw64/                     # OPTIONAL Windows-native WinLibs GCC 14.2.0 UCRT (only with --with-winlibs)
├── downloads/                           # debs/*.deb (6 packages, ~65 MB, kept for MinGW re-extraction); rustup-init.sh / winlibs.zip fetched on demand
└── README not present; this file is the reference.
```

Current artifact sizes (2026-12-24): toolchain ≈1.4 GB cold (~1.8–1.9 GB after a full
root build re-extracts `cargo/registry/src`, ~0.47 GB, from the `.crate` cache);
`.research/env/hello` source only (~150 KB; the `target/` glow 509 MB and
`target-wgpu/` 860 MB dirs from 2026-12-18 were cleaned and rebuild on demand); root
`target/` is created by the real app's build and is absent in a clean tree.

**Why the Ubuntu packages are relocatable:** `apt-get download` + `dpkg-deb -x` into
`$ROOT/mingw-linux` preserves the `usr/` prefix; GCC computes its include/libexec/lib
paths relative to its own binary (`usr/bin/../lib/gcc/...`, `.../../../../../x86_64-w64-mingw32/...`),
so the extracted toolchain works from any directory without root. Verified with
`x86_64-w64-mingw32-gcc-posix -print-search-dirs`.

### Package versions (Ubuntu 24.04 noble)

| Package | Version | Purpose |
|---|---|---|
| `gcc-mingw-w64-x86-64-posix` (+ `-posix-runtime`, `gcc-mingw-w64-base`) | 13.2.0-6ubuntu1+26.1 | C compiler/linker driver: `x86_64-w64-mingw32-gcc-posix` |
| `binutils-mingw-w64-x86-64` | 2.41.90.20240122-1ubuntu1+11.4 | `ld`, `ar`, `dlltool`, `windres`, `objdump`, `nm` |
| `mingw-w64-x86-64-dev` (+ `mingw-w64-common`) | 11.0.1-3build1 | headers, `crt2.o`, import libs (`libuser32.a`, `libshell32.a`, `libopengl32.a`, …) |
| WinLibs (optional) | `winlibs-x86_64-posix-seh-gcc-14.2.0-mingw-w64ucrt-12.0.0-r3.zip` | Windows-native GCC 14.2 UCRT; sha256 `88868d74…6efcaeb9` verified |

---

## 4. Options evaluated and why this path was chosen

The target is **`x86_64-pc-windows-gnu`**, compiled on Linux with the Linux-hosted
MinGW-w64 toolchain from Ubuntu packages.

| Option | Verdict | Why |
|---|---|---|
| **A. rustup in WSL (`x86_64-pc-windows-gnu`) + Linux MinGW-w64 from Ubuntu debs** | **CHOSEN — works** | Linker is an ELF binary, so it takes Linux paths (`/home/...`) directly; zero path translation; fast (~0.1–1 s links); `windows 0.101` raw-dylib + `eframe`/`wgpu` link cleanly; no root needed (`apt-get download` + `dpkg-deb -x`). |
| B. WinLibs `gcc.exe` (Windows PE) as linker, run via WSL interop | **Rejected as cross-linker** | rustc passes Linux paths and `-o /home/.../x.exe`; a native Windows gcc cannot resolve `/home/...` (no MSYS path translation). Would need a wrapper translating every file arg / output to `\\wsl.localhost\...` (9p) — fragile and slow. Kept only as an optional Windows-native fallback (`winlibs/`). |
| C. `cargo-xwin` + `x86_64-pc-windows-msvc` (clang/lld + MSVC CRT/SDK) | **Not needed / not tested** | Would add a second toolchain to fetch and maintain (clang, lld, llvm-lib/rc, MSVC CRT/SDK download, `cargo-xwin` install). Option A worked immediately; no evidence MSVC is required (the app only needs OS DLLs and the `windows` crate). Worth trying only if MSVC-specific link errors appear (e.g. `link.exe`-only libs). |
| D. rustup on Windows + WinLibs/MinGW | **Not needed** | Windows has no Rust and we'd still need a toolchain install + PATH plumbing; WSL-hosted builds are faster to iterate and scriptable from the agent. |
| E. Alternative GUI stacks (egui + winit + glow direct, slint, native Win32) | **Not needed** | eframe 0.38.1 release hello builds in ~1m40s clean and runs in 126 MB (glow); well under the ">10 min" threshold. Revisit only if eframe fails a real requirement. |

---

## 5. Environment variables and linker configuration

`source scripts/windows-env.sh` (idempotent; resolves `SMOOTHSCROLL_REPO_ROOT` from
its own location and picks the toolchain root automatically: `$SMOOTHSCROLL_TOOLCHAIN_ROOT`
→ `<repo>/.research/env/toolchain` → `$HOME/.local/share/smoothscroll-rs`).

| Variable | Value |
|---|---|
| `SMOOTHSCROLL_TOOLCHAIN_ROOT` | `<repo>/.research/env/toolchain` |
| `RUSTUP_HOME` | `$ROOT/rustup` |
| `CARGO_HOME` | `$ROOT/cargo` (shared registry cache; already warm) |
| `PATH` | `$CARGO_HOME/bin` + `$ROOT/mingw-linux/usr/bin` prepended |
| `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER` | `$ROOT/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix` |
| `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_AR` | `$ROOT/mingw-linux/usr/bin/x86_64-w64-mingw32-ar` |
| `CC_x86_64_pc_windows_gnu` / `CXX_…` / `AR_…` | same gcc / `x86_64-w64-mingw32-g++-posix` / ar (for any `cc`-crate C/C++ dependency) |
| `CARGO_BUILD_TARGET` | `x86_64-pc-windows-gnu` (default; disables with `CARGO_BUILD_TARGET= cargo …`) |
| `SMOOTHSCROLL_MINGW_BIN`, `SMOOTHSCROLL_MINGW_GCC`, `SMOOTHSCROLL_MINGW_AR`, `SMOOTHSCROLL_WIN_TARGET`, `SMOOTHSCROLL_WIN_DEPLOY_DIR` | helper values for scripts (`E:\SmoothScrollTest`) |

No repo-root `.cargo/config.toml` is required: Cargo reads the `CARGO_TARGET_<TRIPLE>_*`
env vars and `CARGO_BUILD_TARGET` directly (verified: the hello app builds with **no**
`.cargo/config.toml` anywhere).

If you prefer a config file instead (e.g. so plain `cargo build --release` works in a
shell that did not source the env script), the equivalent template is:

```toml
# .cargo/config.toml  (generated by: scripts/setup-windows-build.sh --write-config)
[build]
target = "x86_64-pc-windows-gnu"

[target.x86_64-pc-windows-gnu]
linker = "$HOME/projects/SmoothScroll/.research/env/toolchain/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix"
ar = "$HOME/projects/SmoothScroll/.research/env/toolchain/mingw-linux/usr/bin/x86_64-w64-mingw32-ar"
```

`--write-config` is opt-in and was **not** run here (root `Cargo.toml`/config untouched).
Paths are absolute; paths are relative to the toolchain root, so regenerate if it moves.

Other Cargo flags worth knowing for this target:

* `RUSTFLAGS="-C link-arg=-static"` — not needed today (see §10: no MinGW runtime DLL
  imports), but if a future C dependency pulls `libgcc_s_seh-1.dll` / `libwinpthread-1.dll`,
  `-C link-arg=-static` (or `-static-libgcc -static-libstdc++`) makes the exe standalone.
  Prefer putting `rustflags` under `[target.x86_64-pc-windows-gnu]` in config, not global
  `RUSTFLAGS`, to avoid invalidating the host/proc-macro cache.
* `strip = true` (root release profile) / `strip = "symbols"` (hello) — the GNU toolchain
  has `strip`; root release exe currently built at 264 KB (early skeleton), hello 12.6 MB
  (glow, egui + fonts + windows bindings).
* `panic = "abort"` (root release profile): works; see §6.3 for panic logging.

---

## 6. Building

### 6.1 Real app (repo root)

```bash
cd $HOME/projects/SmoothScroll
source scripts/windows-env.sh
cargo build --release
# -> target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe
```

* The lead's `crates/smoothscroll-app/Cargo.toml` currently has
  `eframe = { workspace = true, features = ["glow", "default_fonts"] }`, i.e. the glow
  renderer, **without** `system_fonts`; therefore Chinese text requires loading a CJK
  font explicitly (see §8.3) — otherwise CJK glyphs render as tofu/blank.
* Root `[profile.release]` is `opt-level=3, lto="fat", codegen-units=1, panic="unwind",
  strip=true` (measured +0.35% size vs thin+abort; unwind keeps the `catch_unwind`
  guards effective). That is fine with the GNU target; fat LTO + `codegen-units=1`
  makes release builds noticeably slower than hello's profile (hello: `lto=false`,
  `codegen-units=16`). For quick local iterations use `cargo build` (dev profile,
  `[profile.dev.package."*"] opt-level = 3`) or `cargo check`; only use
  `cargo build --release` for the final artifact.
* `cargo clean` at repo root deletes the shared `target/` (all targets build there;
  `target/x86_64-pc-windows-gnu/` for this target) — avoid while teammates build.
* Never run two cargo builds in the same target dir concurrently; Cargo takes a lock
  and the second waits. Use a separate `CARGO_TARGET_DIR` for trial builds.

### 6.2 Validation app `hello` (`.research/env/hello/`)

Standalone package (`[workspace]` in its Cargo.toml so the root workspace ignores it —
a nested crate without `[workspace]` is pulled into the root workspace and fails to
resolve members).

```bash
cd $HOME/projects/SmoothScroll/.research/env/hello
cargo build --release --bin hello                     # glow (default feature)
# -> target/x86_64-pc-windows-gnu/release/hello.exe
CARGO_TARGET_DIR=$PWD/target-wgpu cargo build --release --bin hello \
    --no-default-features --features wgpu-renderer    # wgpu build
# -> target-wgpu/x86_64-pc-windows-gnu/release/hello.exe
cargo build --release --bin winapi-check              # console API validator
# -> target/x86_64-pc-windows-gnu/release/winapi-check.exe
```

Features: `glow-renderer` (default; `eframe/glow` + `eframe/default_fonts`) vs
`wgpu-renderer` (`eframe/wgpu` + `eframe/default_fonts` + `eframe/system_fonts`).
Use separate target dirs for the two feature sets; toggling features in one target dir
rebuilds the whole graph.

Run on the Windows desktop: build the exe, copy it to `E:\SmoothScrollTest\hello\`,
launch it from Windows with `--topmost --auto-exit 40`, then use
`scripts/win-capture.ps1` (§9.4) for screenshots and `Get-Process` (§7.2) for memory:

```bash
cd $HOME/projects/SmoothScroll
source scripts/windows-env.sh
(cd .research/env/hello && cargo build --release --bin hello)     # glow
# wgpu: (cd .research/env/hello && CARGO_TARGET_DIR=$PWD/target-wgpu cargo build --release --bin hello --no-default-features --features wgpu-renderer)
```

The one-off `scripts/run-hello-windows.sh` wrapper used for the 2026-12-18 validation
was scratch-only and is not part of the repo; `scripts/run-on-windows.sh` targets the
real app's CLI, not `hello`.

Console validator (stdout comes back to WSL directly, all 5 checks pass):

```bash
pwsh -NoProfile -NonInteractive -Command '& "E:\SmoothScrollTest\hello\winapi-check.exe" --observe-ms 1200'
```

### 6.3 GUI subsystem / no console window

`hello` uses `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`; release
builds are PE subsystem **2 (Windows GUI)** — no console window appears, stdout/stderr are
lost. Console validator stays subsystem 3 (CUI). Verify any exe:

```bash
$ROOT/mingw-linux/usr/bin/x86_64-w64-mingw32-objdump -p target/x86_64-pc-windows-gnu/release/hello.exe \
  | grep -E 'Subsystem|DLL Name'
# Subsystem 00000002 (Windows GUI)  /  00000003 (Windows CUI)
```

Because panics are invisible in a GUI-subsystem app, `hello` logs to a file next to the
exe (`hello.log`, `hello-panic.log` via `std::panic::set_hook`) and passes the log path
through `HelloApp`. **The real app should do the same**: install a panic hook + file
logger (e.g. `%LOCALAPPDATA%\SmoothScroll\logs\…` or next to the exe during development);
`--auto-exit`/file logging made every check observable without a console.

Note: for the `--system-font-only` test, `hello` also accepts `--system-font-only`
(skip explicit CJK font, rely on `eframe/system_fonts` — only meaningful in the wgpu build).

---

## 7. Results

### 7.1 Build times (clean target dirs, 8 cores, shared with teammates' builds)

| Build | Wall time (clean) | Peak RSS | Incremental rebuild after tiny source edit | Exe size |
|---|---|---|---|---|
| `hello` glow release (`--release --bin hello`) | **1m38.9s** (earlier same dependency graph: 1m07s) | 1.01 GB | **~0.9–1.1 s** | 12,635,648 B (12.6 MB) |
| `hello` wgpu release (`--no-default-features --features wgpu-renderer`) | **1m41.05s** | 1.22 GB | ~1.3 s | 20,673,024 B (20.7 MB) |
| `winapi-check` release (deps already built) | ~0.6–1 s | — | — | 910,848 B |
| `cargo fetch` (first time ever, network via proxy) | 1m37s (one-off; cached in shared `CARGO_HOME` now) | — | — | — |

`eframe`/`egui` are **not** heavy here (~1.5–2 min clean release on 8 cores including
wgpu; ~1 min for glow). No alternative GUI stack is warranted by build time.

### 7.2 glow vs wgpu on this desktop

Both render correctly on the real Windows desktop (Intel Arc 130T, 3840×2160 @ 175 %,
interactive session; captured with `CopyFromScreen`).

| Build | Renderer | Renders? | Idle working set | Private bytes | Screenshot |
|---|---|---|---|---|---|
| glow | OpenGL via `glutin` (WGL) + `egui_glow` | **YES** | **126.0–126.1 MB** (one earlier run 141.7 MB) | 80.2–80.8 MB | `.research/env/screenshots/hello-glow-window.png`, `hello-glow-full.png` |
| wgpu | `wgpu 30.0.2` (DX12) + `egui-wgpu` | **YES** | **347.2 MB** | 341.7 MB | `.research/env/screenshots/hello-wgpu-window.png`, `hello-wgpu-full.png` |
| wgpu `--system-font-only` | wgpu, eframe `system_fonts` fallback (fontique/skrifa) instead of explicit msyh.ttc | **YES** — Chinese rendered via fallback | 313.7 MB | 315.6 MB | `.research/env/screenshots/hello-wgpu-sysfont-window.png`, `hello-wgpu-sysfont-full.png` |

Memory method: `Get-Process -Id <pid> | WorkingSet64 / PrivateMemorySize64`, sampled 5 s
after launch and again ~2 s later during capture (values stable). Working set includes
shared GPU/driver mappings, so compare same-method numbers; glow is **~2.75× lighter**
than wgpu. Exe is also 12.6 MB vs 20.7 MB. **Use glow** for SmoothScroll; wgpu is a
verified fallback (e.g. if OpenGL is unavailable on some target machine — e.g. RDP/VM
with only GDI Generic OpenGL 1.1 would likely break glow; wgpu/DX12 is the safer
fallback there).

Screenshots were captured while the validation window was `HWND_TOPMOST` over the
active desktop app; the full-desktop PNG shows it on the real desktop, the window crop
is legible. `read_image` verification of `hello-glow-window.png`: Chinese heading,
body text and button render sharply; six `[OK]` checks listed. Same for wgpu.

### 7.3 Win32 API validation (`windows` crate 0.101, GNU target)

Validated both in the console `winapi-check.exe` (5 checks) and in the GUI `hello.exe`
(6 checks incl. window activation). Exact log evidence:
`.research/env/logs/winapi-check.log`, `hello-glow-hello.log`, `hello-wgpu-sysfont.log`
(also on Windows at `E:\SmoothScrollTest\hello\*.log`).

| API | Result | Detail / notes |
|---|---|---|
| `GetForegroundWindow` + `GetWindowTextW` | **OK** | console run: `hwnd=0x1470A42 title="微信"`; hello runs: `title="DeepSeek Harness"` (the foreground app when launched from WSL — see §9.3 foreground lock) |
| `EnumDisplayMonitors` + `GetMonitorInfoW` | **OK** | DPI-aware hello: `1 monitor(s): [0] 0,0 3840x2160 work=0,0 3840x2076 primary`. Non-DPI-aware console exe: `2194x1234 work=0,0 2194x1186` (same physical screen virtualized at 175 %). **Call `SetProcessDpiAwarenessContext` (or let winit/eframe do it) before using monitor metrics for positioning.** eframe/winit sets per-monitor DPI awareness. |
| `RegisterHotKey` / `UnregisterHotKey` | **OK** | `Ctrl+Alt+F9` (`MOD_CONTROL|MOD_ALT|MOD_NOREPEAT`, id `0x5343`) registered then immediately unregistered (hwnd `NULL` → thread-scoped). No hotkey left registered. |
| `Shell_NotifyIconW` | **OK** | `LoadIconW(None, IDI_APPLICATION)` + `NIF_MESSAGE|NIF_ICON|NIF_TIP`, `uID=0x5343`; `NIM_ADD` ok, `NIM_DELETE` ok. Temporary tray icon removed immediately; real app should reuse the same pattern (own `uID`, callback message `WM_APP+…`, cleanup on exit). |
| `SetWindowsHookExW(WH_MOUSE_LL)` + `UnhookWindowsHookEx` | **OK** | Installed on the calling thread (console: pump `PeekMessageW/TranslateMessage/DispatchMessageW` for 1200 ms; GUI: installed on the eframe UI/winit loop thread for ~1100 ms), then unhooked and verified `OK`; `events observed=0` in both runs because no mouse movement happened during the observation window. `MouseHook` has a `Drop` safety net; process exit also removes hooks. **Never leave a global mouse hook installed in an unattended run** — both test binaries are bounded and always unhook before exit; no `hello.exe`/`winapi-check.exe` remains running. |
| `SetWindowPos(HWND_TOPMOST)` + `SetForegroundWindow` + `ShowWindow`/`BringWindowToTop` | **OK** (hello `--topmost`) | `topmost=true; SetForegroundWindow=false`. `SetForegroundWindow` fails the foreground lock for a background/WSL-launched process, but `SetWindowPos(HWND_TOPMOST)` reliably raised the window above the active app for the screenshot. `GetForegroundWindow` still reports the previously active app (foreground title in log = "DeepSeek Harness"), as expected. |
| `RegisterClassExW` / `CreateWindowExW` / `DestroyWindow` / `DefWindowProcW` | **OK** | Used by `winapi-check.exe` to create a hidden top-level window as `NOTIFYICONDATAW.hWnd`; destroyed on drop. Same pattern works for a tray-only helper window if needed. |

Linking notes: `windows 0.101` uses `windows-link` → `#[link(kind="raw-dylib")]` on all
Windows targets (no `windows_x86_64_gnu` import-lib crate needed). Rust 1.100 + GNU ld
2.41 handle raw-dylib; `winapi-check.exe` imports `user32.dll`, `shell32.dll`,
`oleaut32.dll`, etc. directly. No `dlltool`/`windres` step was needed.

---

## 8. Hello app details (`.research/env/hello/`)

### 8.1 Files

| File | Purpose |
|---|---|
| `Cargo.toml` | `ss-hello` package (lib `ss_hello` + bins `hello`, `winapi-check`); standalone `[workspace]`; eframe `=0.38.1` (default-features off), `windows 0.101` (features: Foundation, Graphics_Gdi, System_LibraryLoader, UI_Input_KeyboardAndMouse, UI_Shell, UI_WindowsAndMessaging), `raw-window-handle 0.6`; release profile `opt-level=3, lto=false, codegen-units=16, strip="symbols"` |
| `src/winapi.rs` | shared Win32 validation: checks + `MouseHook` + `HiddenWindow` + `activate_window` |
| `src/lib.rs` | log path/append helpers |
| `src/main.rs` | `hello` GUI (eframe 0.38 `App::ui` API) |
| `src/bin/winapi_check.rs` | console validator |
| `README.md` | short usage |
| `target/`, `target-wgpu/` | build dirs for glow / wgpu feature sets (gitignored via `.gitignore`) |

### 8.2 eframe 0.38 API notes (differs from older egui docs)

* `eframe::App` in 0.38 uses `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame)`
  (plus optional `logic`), **not** `fn update(&mut self, ctx, frame)`. Wrap content in
  `egui::CentralPanel::default().show(ui, |ui| { … })`.
* Renderer selection: `NativeOptions { renderer: eframe::Renderer::Glow, .. }` /
  `Renderer::Wgpu`; each variant only exists if the matching eframe feature is enabled.
  `Renderer::default()` is `Wgpu` when both features are on, `Glow` when only glow is on.
* eframe 0.38 default features now include `wgpu` + `system_fonts` (not glow). With
  `default-features = false`, enable explicitly: glow = `features = ["glow", "default_fonts"]`;
  add `"system_fonts"` for automatic CJK fallback (pulls `fontique`/`skrifa`).
* Window title/position: `ViewportBuilder::default().with_title(…).with_inner_size([1120.0, 800.0]).with_position([620.0, 260.0])`
  — logical points; at 175 % the physical window is 1960×1400 at (1085, 455) plus
  decorations (rect `1085,455,3069,1919`).
* Getting the HWND in eframe: `frame.winit_window()` → `raw_window_handle::HasWindowHandle::window_handle()`
  → `RawWindowHandle::Win32(h)`; in rwh 0.6 `h.hwnd` is `NonZero<isize>` →
  `HWND(h.hwnd.get() as *mut c_void)`.

### 8.3 Chinese text / fonts (important for the real app)

* egui's default fonts have **no CJK glyphs**. In the glow build, `hello` loads
  `C:\Windows\Fonts\msyh.ttc` (Microsoft YaHei, face index 0) via
  `FontDefinitions`/`FontData::from_blob(Arc::new(bytes), 0)` and inserts it at the front
  of `Proportional` (also appended to `Monospace`). Candidate fallback list:
  `msyh.ttc`, `simhei.ttf`, `Deng.ttf`, `simsun.ttc`, `msjh.ttc` (all present here).
  Font index 0 works for `.ttc` in epaint 0.38 (skrifa handles collections).
* Alternative: enable `eframe/system_fonts` (as in the wgpu build) and eframe uses
  `egui_system_font_provider` (fontique/DirectWrite) to find fallback fonts on demand —
  verified rendering Chinese with **no** explicit font (`--system-font-only` screenshot).
  Cost: extra crates (`fontique`, `skrifa`, …) and slower font startup; the file is
  memory-mapped, not copied.
* For deterministic UI across machines, bundling a CJK font file (or loading
  `C:\Windows\Fonts\msyh.ttc` at runtime, as hello does) is recommended; check the
  license if you embed a font.
* egui also has `egui::FontData` + `Context::add_font(FontInsert { … })`; `set_fonts` is
  fine when called once in `CreationContext`.

---

## 9. Deploying, launching, screenshotting from WSL

> **Historical research notes (v2.1.0-era harness: `hello`, manual PowerShell copies,
> Tauri-era installed app).** Current usage is `scripts/run-on-windows.sh --help` and
> `docs/NATIVE_REWRITE.md` §7: the script deploys to
> `<deploy-dir>\<name>\smoothscroll-native.exe`, uses a scratch `--config-dir` under
> the deploy root, writes screenshots under `<deploy-dir>\shots`, and refuses the
> installed folder, the production app-data tree and system/user directories on both
> the bash side and the Windows realpath guard (`install-path-guard.ps1`). Manual
> recipes below bypass those guards — prefer the script.

All recipes assume the env script is sourced (`SMOOTHSCROLL_WIN_DEPLOY_DIR` defaults to
`E:\SmoothScrollTest`). The installed app is this native build
(`E:\SmoothScrollRust\smoothscroll-native.exe`); **never write to that folder, never
kill `smoothscroll-native.exe` by name, and keep any old Tauri/WebView2 build closed.**

### 9.1 Copying the exe (because `/mnt/e` is read-only for Linux here)

> Historical manual recipe; `scripts/run-on-windows.sh` now performs the copy after its
> path guards (installed folder / production app-data tree / system+user dirs) and
> scratch-config checks. Manual copies bypass those guards.

Windows PowerShell can read/write both sides, so copy from the UNC view of the WSL path:

```bash
EXE_WSL="$HOME/projects/SmoothScroll/target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe"
pwsh -NoProfile -NonInteractive -Command "
  New-Item -ItemType Directory -Force -Path 'E:\SmoothScrollTest\smoothscroll-app' | Out-Null
  Copy-Item -LiteralPath '$(wslpath -w "$EXE_WSL")' -Destination 'E:\SmoothScrollTest\smoothscroll-app\smoothscroll-app.exe' -Force
"
```

`wslpath -w <path>` → `\\wsl.localhost\Ubuntu\home\<user>\...`; `wslpath -u 'E:\...'` → `/mnt/e/...`.
Works for any exe up to tens of MB (hello 12–21 MB copies in well under a second).

### 9.2 `scripts/run-on-windows.sh` — deploy + launch + verify + screenshot + memory + stop

> Current options/exit codes: `scripts/run-on-windows.sh --help`. The script deploys
> to `<deploy-dir>\<name>\<exe>` and uses a **scratch config dir** under the deploy
> dir (`--config-dir`, default `<deploy-dir>\<name>\config`; the app skips autostart
> reconciliation for custom dirs). Deploy base/dir/exe, config dir and seed are refused
> under the installed folder (`E:\SmoothScrollRust`), the production app-data tree
> (`%APPDATA%\SmoothScroll\SmoothScroll`, including `config/`), and
> Windows/ProgramData/ProgramFiles or sensitive user folders
> (Documents/Desktop/Downloads/Pictures/Music/Videos/OneDrive/`AppData\Roaming`,
> profile roots; `%TEMP%` stays usable) — on the bash side **and** in the Windows
> realpath guard (`install-path-guard.ps1`, which also resolves junctions/symlinks/8.3
> aliases). `--out-dir` gets the same denials, `--seed-config` also refuses the
> installed folder, `--tag` may not start with `-`, and the generated launch script
> guards `$PSStyle` for PowerShell 7.0/7.1. `--allow-external-config-dir` only
> relaxes the scratch-root containment, never those denials.

```bash
scripts/run-on-windows.sh <exe-wsl-path> [options] [-- <app args...>]
#   --name <name>        deploy subfolder / process name (default: exe basename w/o .exe)
#   --tag <tag>          screenshot prefix (default: name; safe component, no leading '-')
#   --deploy-dir <win>   scratch Windows root (default: $SMOOTHSCROLL_WIN_DEPLOY_DIR or E:\SmoothScrollTest)
#   --out-dir <wsl>      where PNGs are copied (default <repo>/.research/env/screenshots;
#                        canonicalized and held to installed/prod/system/user denials)
#   --config-dir <win>   scratch config dir (default <deploy-base>\<name>\config)
#   --seed-config <wsl>  seed settings JSON (start_with_os forced false; requires the script-managed config dir)
#   --allow-external-config-dir  config dir outside the scratch root (still refused for prod/installed/system dirs)
#   --settle-ms <ms>     delay after the window appears before sampling/capture (default 2500)
#   --keep               leave the runtime + UI child running (default: stop both)
#   --no-capture         skip screenshots
```

Steps: Windows-side realpath preflight + deploy copy to `<deploy-dir>\<name>\<exe>`
→ `Start-Process` with the scratch `--config-dir` and `--show-settings` → poll the
same-exe window (up to 20 s) → wait `--settle-ms` → sample
`WorkingSet64/PrivateMemorySize64` 3× at 1 s → invoke `scripts/win-capture.ps1` with the
**exact PID and `-ExePath`** (full desktop + crop of the window; stale outputs removed
first) → copy PNGs back from `<deploy-dir>\shots` → stop processes whose
`ExecutablePath` equals the deployed scratch exe (unless `--keep`), verifying the PID
parsed from the launch output still maps to that exe. A missing window, capture
failure, missing fresh screenshot, copy failure, stop failure or leftover process makes
the script exit non-zero; missing/invalid app-args JSON or a missing path guard fails
before launch. Query runs (`-- --version`/`-V`/`--help`/`-h`) print the app's
stdout/stderr and exit 0 without capture/stop. `--minimized` runs expect no window and
capture the desktop only (`-FullOnly`).

Example for the real app (keep it open after capture):

```bash
source scripts/windows-env.sh
scripts/build-windows.sh
scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe --keep
# stop the exact instance later:  pwsh -Command 'Stop-Process -Id <pid>'
```

Manual launch/wait/verify/stop (if you don't want the script):

```bash
pwsh -NoProfile -NonInteractive -Command '
  $p = Start-Process -FilePath "E:\SmoothScrollTest\smoothscroll-app\smoothscroll-app.exe" -PassThru
  "pid=$($p.Id)"
  Start-Sleep -Seconds 4
  Get-Process -Id $p.Id | Select-Object Id,Responding,WorkingSet64,PrivateMemorySize64,MainWindowTitle
'
# stop exactly that PID (replace 12345):
pwsh -NoProfile -NonInteractive -Command 'Stop-Process -Id 12345 -Force'
```

**Do not** use `Get-Process -Name smoothscroll-app` / `Stop-Process -Name smoothscroll-app`:
the installed app and any scratch/portable copy share the same exe name
(`smoothscroll-native.exe`; the old v1.41 Tauri build used `smoothscroll-app.exe`), so a
name-based stop can kill a different installation. Always track the PID returned by
`Start-Process -PassThru` / `run-on-windows.sh`, which matches by exact
`ExecutablePath`.

### 9.3 Window visibility, foreground lock, and `--topmost`

A process launched from WSL/PowerShell in the background does **not** get to steal the
foreground under Windows' foreground lock: `SetForegroundWindow` returned `false` and
`GetForegroundWindow` stayed on the previously active app ("DeepSeek Harness" in our
runs). The window is created **behind** the active/maximized app and is not visible in a
desktop screenshot until raised. Solutions used/validated:

* `hello --topmost` calls `ShowWindow(SW_SHOW)` + `SetWindowPos(HWND_TOPMOST, SWP_NOMOVE|SWP_NOSIZE|SWP_SHOWWINDOW)`
  + `BringWindowToTop` + `SetForegroundWindow` on the first frame. `topmost=true` (works),
  `SetForegroundWindow=false` (expected); the window is visible and on top.
* For the real app: when launched by the user (Explorer/Start menu) it will be foreground
  normally. For background/tray activation, to show a window from a tray click, call
  `ShowWindow(SW_SHOW)` + `SetForegroundWindow(hwnd)` (a tray click usually grants
  foreground rights), and if needed fall back to a brief
  `SetWindowPos(HWND_TOPMOST)` then clear topmost (`HWND_NOTOPMOST`) after activation.
  `hello`'s `winapi::activate_window(hwnd, topmost)` is a tested starting point.
* `hello` also supports `--auto-exit <secs>` so test windows self-close even if a script
  dies; the 2026-12-18 validation runs always passed `--topmost --auto-exit 40`.

### 9.4 Screenshot capture (`scripts/win-capture.ps1`)

```bash
pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(wslpath -w scripts/win-capture.ps1)" \
    -OutDir 'E:\SmoothScrollTest\shots' -Tag hello-glow -ProcessId <pid>
```

* Uses `System.Windows.Forms.SystemInformation.VirtualScreen` (the union of all
  monitors; equal to `PrimaryScreen.Bounds` on a single-monitor setup) +
  `Graphics.CopyFromScreen` (physical pixels: 3840×2160) →
  `E:\SmoothScrollTest\shots\<tag>-full.png`.
* Crops to the process's main window (`GetWindowRect(MainWindowHandle)`) →
  `E:\SmoothScrollTest\shots\<tag>-window.png` (hello: 1984×1464). The crop is what you
  want for legible visual verification; the full desktop proves it's on the real desktop.
* Prints `full=… size=… foreground=[…]`, `proc pid=… hwnd=… rect=… wsMB=… privateMB=… title=[…]`,
  `window=… size=…` (UTF-8: `[Console]::OutputEncoding = UTF8`, `$PSStyle.OutputRendering='PlainText'`).
* Scripts run from a UNC path (`\\wsl.localhost\…\scripts\win-capture.ps1`) need
  `-ExecutionPolicy Bypass`; local `C:\...` scripts do not (machine policy is RemoteSigned).
  No `.bat`/`.cmd` files were created (Windows scripts are `.ps1`, run with `pwsh` 7).
* Viewing: `read_image` on the PNG; images copied into `.research/env/screenshots/`.
* On Linux-side you can also crop/annotate with Python `PIL` 12.1.1 (available).

### 9.5 Memory measurement

`WorkingSet64` (includes shared GPU/driver pages) and `PrivateMemorySize64` via
`Get-Process -Id <pid>`, sampled in `run-on-windows.sh` at +2.5 s/+3.5 s/+4.5 s after the
window appears and again at capture; values were flat (e.g. glow `126/80.8 MB` ×3).
Values reported in §7.2. For comparison across builds always use the same sampling point
(after the first frames settle; startup spike is higher).

---

## 10. Bundling & runtime considerations

**DLL imports of built binaries (checked with `x86_64-w64-mingw32-objdump -p`):**

* `hello.exe` (glow, 12.6 MB): `KERNEL32.dll, USER32.dll, GDI32.dll, OPENGL32.dll, SHELL32.dll,
  OLE32.dll, OLEAUT32.dll, DWMAPI.dll, UXTHEME.dll, IMM32.dll, WS2_32.dll, msvcrt.dll,
  ntdll.dll, userenv.dll, bcryptprimitives.dll, api-ms-win-core-synch-l1-2-0.dll,
  api-ms-win-core-winrt-error-l1-1-0.dll` — **all Windows OS DLLs**.
* `winapi-check.exe`: same set minus OpenGL/DWM/UXTHEME; adds nothing third-party.
* **No `libgcc_s_seh-1.dll`, `libwinpthread-1.dll`, `libstdc++-6.dll` or `libgcc-*.dll`**
  imports were produced with the Ubuntu MinGW gcc + Rust 1.100 windows-gnu std. The exe
  is a single self-contained file; no MinGW runtime DLLs need to be shipped.
  (If a future native C/C++ dependency starts importing them, add `-C link-arg=-static`
  or `-static-libgcc -static-libstdc++` via target rustflags and re-check imports.)
* CRT: Rust's `x86_64-pc-windows-gnu` std links `msvcrt.dll` (OS component, present on
  every Windows since XP); the Ubuntu mingw-w64 default is also msvcrt. No UCRT
  redistribution is needed for Win10/11. WinLibs (UCRT) was not used for linking, so
  `ucrtbase.dll`/`api-ms-win-crt-*` is not required; if you switch to the WinLibs
  toolchain (Windows-native), re-check imports for UCRT/`api-ms-win-crt-*` (still OS
  components on Win10+, but Win7/8 would need the UCRT redistributable — not a target).
* x64 only (`x86_64-pc-windows-gnu`); no 32-bit/ARM64 build attempted.
* `strip = true`/`"symbols"` in release (root profile has `strip = true`) trims the exe;
  a `.pdb` is not emitted by the GNU toolchain. For crash diagnosis build with
  `strip = false` + `debug = 1` (or `2`) temporarily.

**Assets:** `include_bytes!`/`include_str!` embedding is the most robust (single exe,
no cwd assumptions). If files are read at runtime, resolve relative to
`std::env::current_exe()`'s parent or `%LOCALAPPDATA%`/`%APPDATA%` — do **not** assume
the process cwd is the exe dir (launched via `Start-Process` the cwd may be
`C:\Windows\System32` or a UNC path; WSL-launched processes often inherit a
`\\wsl.localhost\...` cwd that some Win32 APIs handle poorly). Write logs/settings to
`%LOCALAPPDATA%\SmoothScroll\` (or next to the exe for dev), never into
`E:\SmoothScroll` (installed app dir) and never into Program Files.

**Antivirus / SmartScreen:** the machine runs Windows Defender; freshly built unsigned
exes copied to `E:\SmoothScrollTest\` launched without prompts in every run here (no
block, no Defender quarantine observed). Unsigned release exes shared with users will
trigger SmartScreen "unknown publisher" — code signing is out of scope/not set up.
If a future build is slow to start or gets locked/blocked, check `Get-MpThreatDetection`
/ add a dev exclusion (needs admin; not done).

**Single-instance / settings (current state):** the installed app is the native build
(`E:\SmoothScrollRust\smoothscroll-native.exe`) with config in
`%APPDATA%\SmoothScroll\SmoothScroll\config`; the old v1.41 Tauri build used
`E:\SmoothScroll` and the same user-profile settings folder (legacy migration).
`run-on-windows.sh` test deploys under `E:\SmoothScrollTest\<name>\` use a scratch
`--config-dir` and a per-config-dir single-instance mutex, so they never signal the
production runtime or reconcile its HKCU Run value; the installed app uses its own
app-data dir and tray icon (`uID`).

**Icons/manifest:** no `.rc`/resource/icon/manifest was embedded in hello (default
generic app icon; DPI awareness comes from winit/eframe at runtime, not a manifest).
If the real app needs an `.ico`, a version resource, or a DPI-awareness manifest, that
needs `windres`/embedding in `build.rs` (mingw `windres` is available in
`$SMOOTHSCROLL_MINGW_BIN`) — not yet tested. The `windows` crate `SetProcessDpiAwarenessContext`
can be called from Rust too if you need it before winit initializes.

---

## 11. Performance & caching tips

* **Shared `CARGO_HOME`** = `$ROOT/cargo`: the registry cache is warm for eframe 0.38.1,
  egui, windows 0.101, wgpu 30, etc. — no re-download for the team. Keep using
  `source scripts/windows-env.sh` so everyone hits the same cache.
* **One target dir per feature set / trial setup** (as done for glow/`target` vs
  wgpu/`target-wgpu`): toggling `--features` in the same target dir invalidates the
  graph and rebuilds ~1.5 min. For the real app, one target dir is fine (features fixed).
* **Iteration loop:** `cargo check` → `cargo build` (dev; deps opt-level 3 per root
  profile) → `cargo build --release` only for packaging. `cargo check` still needs the
  linker? No — check does not link (fast). `cargo build` for the app itself links with
  GNU gcc (fast, ~0.1–1 s).
* **Release profile cost:** root `[profile.release]` `lto = "fat"` + `codegen-units = 1`
  + `strip = true` + `panic = "unwind"` is the slow part for the real app; consider
  `lto = "off"` / `codegen-units = 16` in a `[profile.release-dev]` or via `--config`
  for fast local release testing:
  `cargo build --release --config 'profile.release.lto=false' --config 'profile.release.codegen-units=16'`.
* **sccache (optional):** prebuilt `sccache` is not installed. It can be installed
  without sudo (`cargo install sccache --locked` or a GitHub release binary) and enabled
  with `RUSTC_WRAPPER=sccache`; it helps when the *same* crates are compiled in many
  different target dirs/worktrees/CI jobs. With a shared persistent target dir the
  built-in incremental cache already makes rebuilds ~1 s, so sccache is not needed here;
  note it does not cache the final link step and adds hashing overhead on a 8-core box.
* **Disk (current, 2026-12-24):** toolchain ≈1.4 GB cold (cargo `registry/src` not
  extracted; a full root build re-extracts ~0.47 GB from the 69 MB `.crate` cache,
  taking it to ~1.8–1.9 GB), hello source ~150 KB (target dirs cleaned; rebuilding
  both glow+wgpu targets ~1.4 GB), root `target/` when built. Kept on purpose for
  offline rebuilds: MinGW debs under `downloads/debs` (~65 MB), cargo `.crate` cache
  + index (~93 MB). WinLibs is not installed (0.86 GB tree + 247 MB zip only with
  `--with-winlibs`).
* **Parallelism:** 8 cores; wgpu build used ~690 % CPU, glow ~600–700 %. Don't run
  multiple cargo builds in the same target dir (Cargo lock) and avoid `cargo clean`
  during teammates' builds.

---

## 12. Caveats, gotchas, troubleshooting

| Symptom | Cause / fix |
|---|---|
| `error: linker 'x86_64-w64-mingw32-gcc' not found` or `linker ... not found` | `source scripts/windows-env.sh` in this shell (`CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER` must be set), or use `scripts/build-windows.sh` / `--write-config`. |
| `failed to load manifest for workspace member .../crates/... No such file or directory` | Root `Cargo.toml` lists a member not yet created (seen while the lead was scaffolding crates); or a nested standalone crate lacks `[workspace]` and gets pulled into the root workspace. Our hello has `[workspace]`. |
| `error: failed to run custom build command`/`cc` errors | No C dependencies currently; if one appears, `CC_x86_64_pc_windows_gnu`/`AR_…` are exported by the env script. |
| `rustup target add` fails with `Read-only file system` | `RUSTUP_HOME`/`CARGO_HOME` point somewhere the sandbox blocks (e.g. `$HOME`). Always source the env script; toolchain root must stay inside the workspace (or use a writable durable dir). |
| `Permission denied` running `winlibs/mingw64/bin/*.exe` from Linux | Those are Windows PE binaries; do not use them as Linux linkers (see §4). |
| `cargo` treats `.research/env/hello` as part of the root workspace | Needs `[workspace]` in `hello/Cargo.toml` (present). |
| Window launches but screenshot shows only the previous app | Windows foreground lock; use `--topmost` for tests or raise the window in-app (§9.3). |
| Chinese shows as tofu/blank | No CJK font loaded. Load `C:\Windows\Fonts\msyh.ttc` (or simhei/Deng/simsun) via `FontDefinitions`, or enable `eframe/system_fonts` (§8.3). |
| Monitor rects are 2194×1234 instead of 3840×2160 | Process is not DPI-aware (console exe). eframe/winit is DPI-aware; for Win32-only helpers call `SetProcessDpiAwarenessContext` early. Mixed DPI-aware/unaware processes get virtualized coordinates. |
| `hello.exe` does nothing / exits silently | GUI subsystem hides stdout; read `hello.log` / `hello-panic.log` next to the exe (or set `--log <path>`). Check `Get-Process -Id` / exit code; `winapi-check.exe` (console) prints errors directly. |
| `Stop-Process -Name smoothscroll-app` would kill the installed app too | Never do that; the installed app and any scratch/portable copy share the same exe name (`smoothscroll-native.exe`; the old v1.41 Tauri build used `smoothscroll-app.exe`). Track the PID from `Start-Process -PassThru` / `run-on-windows.sh` (it matches by exact `ExecutablePath`). |
| `Copy-Item` from `/mnt/e` fails on Linux | `/mnt/e` is read-only to Linux here; copy via PowerShell from `\\wsl.localhost\Ubuntu\...`, or read `/mnt/e/...` (readable) back into the workspace. `run-on-windows.sh` writes screenshots under `<deploy-dir>\shots` and copies them back via the WSL mount (e.g. `/mnt/e/SmoothScrollTest/shots/` when the deploy root is on `E:`). |
| `/tmp` files disappear between tool calls | `/tmp` is per-invocation in this sandbox; use `.research/env/tmp/` (or the workspace) for persistent scratch, and never install the toolchain under `/tmp`. |
| PowerShell output shows `????` for Chinese | Set `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = …; $PSStyle.OutputRendering='PlainText'` at the top of the `.ps1` (done in `win-capture.ps1` and the generated launch scripts). Native console exes (`winapi-check.exe`) print UTF-8 correctly. |
| `pwsh -File` on a script under `\\wsl.localhost\...` fails with SecurityError | Add `-ExecutionPolicy Bypass` (per-session; does not change machine policy). Not needed for scripts on `C:\`/`E:\` (RemoteSigned). |
| Cargo build stuck waiting | Another cargo holds the target-dir lock; wait or use a different `CARGO_TARGET_DIR`. |
| Missing `api-ms-win-crt-*` on an old Windows | Not applicable for Win10/11; our link uses msvcrt/OS DLLs only (§10). |

---

## 13. Reproduce from scratch

```bash
cd $HOME/projects/SmoothScroll
scripts/setup-windows-build.sh          # rustup + windows-gnu std + rustfmt/clippy + Ubuntu mingw debs (idempotent)
scripts/setup-windows-build.sh --check  # verify
source scripts/windows-env.sh
cargo build --release                   # real app -> target/x86_64-pc-windows-gnu/release/
# validation app (source only; run manually per §6.2):
(cd .research/env/hello && cargo build --release --bin hello)
```

Manual from-scratch summary (what the script does):

1. `RUSTUP_HOME=$ROOT/rustup CARGO_HOME=$ROOT/cargo sh <rustup-init.sh> -y --no-modify-path --profile minimal --default-toolchain stable --component rustfmt clippy --target x86_64-pc-windows-gnu`
2. `cd $ROOT/downloads/debs && apt-get download gcc-mingw-w64-x86-64-posix gcc-mingw-w64-x86-64-posix-runtime gcc-mingw-w64-base binutils-mingw-w64-x86-64 mingw-w64-x86-64-dev mingw-w64-common`
3. `for f in *.deb; do dpkg-deb -x "$f" $ROOT/mingw-linux; done`
4. `export PATH=$ROOT/cargo/bin:$ROOT/mingw-linux/usr/bin:$PATH`
   `export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=$ROOT/mingw-linux/usr/bin/x86_64-w64-mingw32-gcc-posix`
   `export CARGO_BUILD_TARGET=x86_64-pc-windows-gnu`
5. `cargo build --release`

Optional WinLibs fallback: `SMOOTHSCROLL_WITH_WINLIBS=1 scripts/setup-windows-build.sh`
(downloads + sha256-verifies + extracts to `$ROOT/winlibs/mingw64`).

---

## 14. Evidence index

| Artifact | Path |
|---|---|
| Screenshots (glow: full desktop + window; wgpu; wgpu system-font-only) | `.research/env/screenshots/hello-glow-{full,window}.png`, `hello-wgpu-{full,window}.png`, `hello-wgpu-sysfont-{full,window}.png` |
| Win32 check logs | `.research/env/logs/winapi-check.log`, `hello-glow-hello.log`, `hello-wgpu-sysfont.log` (also `E:\SmoothScrollTest\hello\*.log`) |
| Validation app source | `.research/env/hello/` (sources + README; target dirs cleaned — rebuild per §6.2) |
| Env script | `scripts/windows-env.sh` |
| Installer / check / config writer | `scripts/setup-windows-build.sh` |
| Build wrapper | `scripts/build-windows.sh` |
| Deploy+launch+verify+screenshot+memory | `scripts/run-on-windows.sh` |
| Windows screenshot helper | `scripts/win-capture.ps1` |
| Toolchain | `.research/env/toolchain/` (`rustup/`, `cargo/`, `mingw-linux/`, `downloads/`; `winlibs/` optional) |

## 15. Not done / limits of this validation

* `cargo-xwin` / `x86_64-pc-windows-msvc` was not exercised; MSVC-only features (e.g.
  `link.exe`-only libs, MSVC CRT) are unproven here.
* WinLibs (Windows-native GCC) was downloaded + checksum-verified + extracted, but never
  used as a linker (Option A sufficed). Its `--version` was not run under interop.
* The wgpu build was confirmed to render; which backend (DX12 vs Vulkan) was selected was
  not introspected (wgpu 30 on Win11/Intel Arc; DX12 is expected). No GPU-fallback or
  software-renderer test (e.g. RDP session/GDI Generic) was done.
* Button click was not automated (button + counter visible in screenshot; click handler
  is a trivial `clicked()` → counter increment). No keyboard/IME text input test.
* Real app UI, tray, hook integration, settings persistence, icon/manifest/resources,
  code signing, long-run memory/stability, and multi-monitor hot-plug were out of scope
  for this env task.
* `--write-config` was not run (root `.cargo/config.toml` untouched);
  `scripts/setup-windows-build.sh --check` and an idempotent re-run were tested.
