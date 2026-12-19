# Design, Architecture & Tech-Stack Review — 2026-12-19

Scope: `crates/smoothscroll-core`, `crates/smoothscroll-platform`,
`crates/smoothscroll-app`, workspace manifests/dependencies, build/toolchain,
CI, release/install, docs/assets. This is a forward-looking design review
(maintainability, ownership, stack, release engineering), not a functional bug
audit; the hazard audit is in `audit-2026-12-19.md`. Three read-only reviews
(core, app/UI, platform/stack) were run in parallel; measurements below are
from this checkout at `344040e`.

**Batch-1 status (implemented same day, commit series after `a8bf92e`):**
P0-1 CI/fmt/clippy baseline, P0-2 MSRV 1.95 + pinned 1.100.1 + `--locked`,
P0-3 fat LTO + unwind, P0-4 idle loop / foreground gating / 220 ms UI poll,
and P0-5 CHANGELOG 2.0.0 + `v2.0.0` tag + release workflow + landing release
trigger freeze + removal of the broken supporters automation are done. See
`CHANGELOG.md` 2.0.0 and the closing section of
`audit-2026-12-19.md`. The temporary GitHub CI/release workflows were later
removed at the user's request (local-only build; no GitHub CI/release
automation). Remaining items are P1/P2.

**Batch-2 status (implemented same day):** P1-6 PE manifest/icon/VERSIONINFO
resources via `build.rs`; P1-5 dead UI event path/write-only state removed and
all app-side Win32 FFI moved into new platform primitives (app no longer
depends on `windows`); P0-3 blocking-I/O hardening (250/300 ms lock timeouts
with retry, non-blocking settings poll with two-tick corrupt confirmation);
platform/lock/process/window primitives covered by 4 platform unit tests; run
locally on Windows; app tests 32. Remaining: P1-1/P1-2/P1-3 core
resolved mode/dead physics model/routing cleanup, P1-4 UI model/sync/view
split, P1-7 probe relocation/pure-helper tests/oracle fixture, P2 items. See
`audit-2026-12-19.md` §8.

**Batch-3 status (implemented same day):** P1-1/P1-2/P1-3 core done
(`mode.rs` with `EngineMode`/`OutputPolicy` + `EffectiveConfig::resolve`,
dead physics-segment/write-only state removed, profile overlay/canonical
lookup/stats-loader cleanup, frozen v1.41 baseline fixture, seeded fuzz;
90 core tests + 174/174 vectors); P1-4 incremental (pure `ui/logic.rs` with
35 tests + `ui/sync.rs`; 67 app tests; no-op touchpad slider removed); P1-7
partial (probe moved to `crates/smoothscroll-probe`, 9 platform tests,
oracle fixture/fuzz; cfg-free helper split, simulator-loop consolidation and
full UI view extraction deferred). Still open: P2 items (event-driven wake,
i18n hot path, further module splits, release polish), `_flags` compat
parameter, list-item canonicalisation on legacy alias paths, stats writer
remaining in app. See `audit-2026-12-19.md` §9.

**Batch-4 status (P2 implemented same day):** event-driven wake (named
main/ui WakeEvents; idle ~1 wake/s, tray/hotkey/UI-save immediate; polling
kept as fallback); flattened i18n maps + cached `Arc<AppSettings>`; stats I/O
owned by app `config` (core stats pure); module splits completed (core
engine/routing/settings tests, platform `apps/` + pure `text`/`classify`/
`device_key`, app `config/`, `runtime/`, `ui/tabs/`, `ui/dialogs/`); core
`_flags` removed, alloc-free process-list matching, simulator helper
consolidated; `--version` side-effect-free; reproducible PE timestamps +
`scripts/build-windows.sh` dist/hash; landing icon fetch hermetic. Tests:
core 94 + 174/174, platform 16 Windows (9 pure on Linux), app 84, probe
55/55 + pacer 5/5. Deliberately not done: legacy cookie-0 tray wrappers kept
as compatibility shims (probe exercises them), landing remains upstream
legacy and is not retargeted for the local-only build, signing/auto-update
remain absent by design. See `audit-2026-12-19.md` §10.

**Batch-5 legacy sweep (implemented same day):** removed the upstream Tauri
`landing/` site (+ its icon fetch), all `.github/` automation/templates and
root Node/commitlint tooling (oracle keeps `research/engine/package.json`);
pruned legacy cookie-0 tray wrappers/fallbacks (probe 54 checks, wrong-cookie
vs matching-cookie); removed dead `touchpad_acceleration_factor` (settings +
14 locale blocks) and `profile_switches` (stats/Stats tab) with a one-shot
startup file migration (`config::drop_legacy_persisted_keys`, skipped for
`--ui-only`/UI child/write-locked settings). Kept on purpose: research
provenance (`docs/research`, `research/engine`), functional Legacy/Pulse
engine modes and v1.41 config migrations, `AppSettings.extra`, local scripts;
signing/auto-update remain absent. Tests: core 95 + 174/174, platform 16/9,
app 85, probe 54/54 + pacer 5/5, node oracle 70/70. See
`audit-2026-12-19.md` §11.

**Performance Batch A status (2026-12-20):** implemented the low-risk
high-value set from the perf audit — A/B cached-input sync + 80 ms coalesce +
borrowed results + immediate Play repaint; runtime settings/stats wake the UI
child with a 1 s idle fallback (idle UI CPU ≈0.78% → 0.31% of a core; hotkey
toggle → UI reload 245 ms); hook `AppTarget` move, 3-key modifier read,
`RID_HEADER` fast path with 4 KiB fallback, 1 s day-check, cached stats keys,
trace-only `motion done`. Still open (Batch B/C): `RwLock<Arc<AppSettings>>`,
hook-lite/Arc target & thread-local device caches, async logger / atomic-save
offload, runtime ≤150 ms UI-open loop + foreground/display caches, ring
`segments` pruning, `t_ref`/font scale, Hindi Devanagari subset. Tests: core
96 + 174/174, platform 16/9, app 93, probe 54/54 + pacer 5/5. See
`audit-2026-12-19.md` §12.

**Performance Batch B status (2026-12-20):** implemented the medium-effort
set — `Arc<AppTarget>` target cache with PID/TTL validation, no
`process_name` copy in `RouteDecision`, `Cow` canonical keys, thread-local
`Arc<str>` device tracking; `RwLock<Arc<AppSettings>>`, 300 ms UI-open
cadence, snapshot/stats change detection (no JSON/clone when unchanged),
5 s foreground HWND cache; UI `t_ref` adoption (261 sites), 5 s monitor cache,
background running-apps/input-devices refresh (10 s TTL). Tests: core 98 +
174/174, platform 16/9, app 106, probe 54/54 + pacer 5/5. Still open:
async/batched logger + atomic-save offload (failure-path only), ring
`segments` pruning (oracle-risky), dialogs' synchronous list enumeration,
font-scale consolidation, Hindi Devanagari subset; runtime/UI live
re-measurement pending an unlocked desktop. See `audit-2026-12-19.md` §13.

**Batch C / residual completion (2026-12-20):** ring-mode finished segments
are folded into a done accumulator (bounded segment count; 174/174 oracle +
fuzz + 1,080-scenario differential harness exact); UWP frame-host roots
bypass target/core caches; device seed + handle-cache generation preserve
touchpad state across hook reinstall/device re-enumeration; logging runs on a
background batched thread with exit flushes; Assign/Excluded dialogs use the
background running-apps cache; Noto Sans Devanagari + Noto Sans Math (`↻`) +
Noto Emoji (`🎮`) close the glyph gaps (coverage script: 0 missing). Tests:
core 101 + 174/174, platform 23/9, app 117, probe 54/54 + pacer 5/5. Retained
by decision: synchronous UI settings save (failure-path only; atomic
merge/close correctness), font-size consolidation (<1 MB, visual risk),
static symbol subsets. Locked desktop prevented final UI idle/toggle and
font visual re-measurement. See `audit-2026-12-19.md` §14–§15.

## Verdict

The architecture is right for the product. No rewrite, framework change or
IPC-server move is justified. The remaining opportunities are coordination
debt and missing engineering scaffolding:

1. **Nothing on the Rust side is gated**: CI only builds/tests `landing/`;
   fmt/clippy/MSRV/`--locked` are not enforced; 20 of 22 recent commits went
   straight to `master`.
2. **Idle work is larger than the runtime needs**: the tray-only loop wakes
   ~66×/s and still resolves foreground/monitor at 4–5 Hz with no UI open.
3. **Safety guards are disabled in release**: `panic = "abort"` makes every
   `catch_unwind` in hooks/tray/hotkey/runtime dead code.
4. **The split architectures leak**: the app has raw Win32 FFI outside the
   platform crate, `shared.rs` imports egui into the runtime side, a dead
   in-process UI event path remains, and 3–4 copies of settings/status and
   engine-mode resolution coexist.
5. **Release truth is behind the code**: no tags, CHANGELOG stops at upstream
   1.36.0, landing still downloads upstream Tauri, and the scheduled
   supporters workflow is broken because README markers were removed.

## Keep (do not "optimize" away)

- **3-crate layering** (`core` pure → `platform` Win32 → `app` runtime/UI) and
  the oracle suite (81 unit + 174 row-exact vectors) as the contract.
- **Tray runtime + on-demand UI child, single exe**: ~12 MB WS tray-only vs
  ~116 MB Tauri; UI is 78–103 MB WS only while open. Don't keep the child warm,
  don't split into separate exes now (unused code is demand-paged; one exe
  avoids duplicate config/shared code).
- **eframe/egui/glow + embedded Noto SC + 14 locales**: the transient 64 MB
  private floor is GL/driver/font-atlas; a Win32 UI would be a second UI stack.
- **Atomic JSON files as source of truth + Win32 mutex/`LockFileEx`/diff-merge**:
  already stress-tested; don't replace with a single-writer request/ack
  protocol or sockets/COM.
- **Idle-gated pacer + `PacerWake` + bounded stop**, hook callback queues only
  (SendInput/stats on the worker), lock-light `RwLock<AppSettings>` snapshot.
- **Persisted config schema** (`extra` flatten, sentinels, version split,
  migration chain), engine math/float order and clamps.
- **Per-user install** (no admin/UAC, HKCU Run, path-scoped uninstaller),
  minimal deps (no clap/async/COM), pinned `eframe`/`winit`/`windows`, and
  `opt-level=3` + `codegen-units=1` + `strip`.
- **Don't chase** the transitive eframe/winit duplicates (`syn` 2/3,
  `miniz_oxide`, `windows-sys` 0.52/0.61) or add `smallvec`/`arrayvec` to the
  core hot path; per-tick `Vec` allocations are noise beside `SendInput`.

## P0 — high value, low risk (do first)

| # | Recommendation | Evidence | Impact / effort |
|---|---|---|---|
| P0-1 | **Add Rust CI + baseline.** Linux job: `CARGO_BUILD_TARGET= cargo test -p smoothscroll-core`, `cargo fmt --check`; Windows job: `cargo check --workspace --all-targets`, `cargo test -p smoothscroll-app`, release build; `--locked`; add `rustfmt`/`clippy` to the bundled toolchain. Do one `cargo fmt --all` first. | `.github/workflows/ci.yml` only runs landing; 81 tests + 174 vectors never run in CI. Baseline: fmt = 27 files / 364 hunks; clippy core = 44 warnings (7 lib + ~40 test, 24× `field_reassign_with_default`). `.research/env` toolchain is minimal (no fmt/clippy); `~/.rustup` has them. | **High / S–M** |
| P0-2 | **Fix MSRV/toolchain truth.** `rust-version = "1.85"` is false: eframe/egui 0.38.1 and `ecolor`/`epaint` require **1.95**. Set `rust-version = "1.95"` (or 1.100), add `rust-toolchain.toml`, pin setup's version, pass `--locked` in `build-windows.sh`. | `cargo metadata` max deps = 1.95; workspace = 1.85; `scripts/setup-windows-build.sh` installs unpinned stable; `build-windows.sh` lacks `--locked`. | **Med-High / S** |
| P0-3 | **Make panic guards real.** `panic = "abort"` disables all 5 `catch_unwind` sites (hooks, hotkey, tray, runtime hook callback). Switch to `lto = "fat"` + `panic = "unwind"`: measured 9,182,208 B vs current 9,149,952 B (**+0.35 %**), while `thin+unwind` is +6.8 %. Alternatively delete the guards/comments and accept abort. | `Cargo.toml:28`; guards at `hooks.rs:99,203`, `hotkey.rs:156`, `tray.rs:442`, `runtime.rs:547`; measured profiles in stack review. | **High / S** |
| P0-4 | **Cut tray-only idle work and align UI cadence.** (a) Main loop sleeps 15 ms (66 wakeups/s) and `poll_foreground()` + `is_os_reduce_motion()` run 4×/s even with no UI; health check adds `foreground_app()` 1 Hz; startup calls `poll_foreground()` twice. Gate foreground/reduce polling on `ui_child.is_some()` (refresh before opening UI/tray), increase idle sleep or wait on events. (b) UI poll guard is 220 ms but frames are scheduled at 250/500/800 ms, so runtime→UI latency is ~0.8–1 s; request the next repaint from `poll_client_files` (220 ms). | `runtime.rs:701-702`, `778-796`, `1034`, `1174-1204`, `810`; `apps.rs:1175-1196`; `ui/mod.rs:368-375`, `1206-1217`; eframe `logic()` runs once per frame. | **High / S** |
| P0-5 | **Release/version truth + dead automation.** Write the 2.0.0 CHANGELOG entry, tag `v2.0.0`, add a release workflow (zip exe + uninstaller + LICENSE/README + `SHA256SUMS`). Decide landing: retarget to this fork/native artifact or freeze it (currently pulls upstream `quangtruong2003` Tauri `SmoothScroll_1.36.0_x64-setup.exe`; `deploy-landing` fires on every release). Remove or repair `update-supporters` (README markers were removed; scheduled run throws; ~800 lines dead JS/state) and consider whether upstream CHANGELOG/app-spec belong under `docs/upstream/`. | `CHANGELOG.md` ends 1.36.0; no tags; `landing/lib/useDownloadUrl.ts:20-37`, `landing/next.config.mjs:10`; `.github/workflows/update-supporters.yml`; `scripts/update-supporters.mjs:286-292`; README has no markers. | **High / S–M** |

## P1 — structural improvements

| # | Recommendation | Evidence | Impact / effort |
|---|---|---|---|
| P1-1 | **Single resolved engine mode/config (core).** `motion_mode`/`v3_active`/quantum/whole-notch rules are derived in settings, duplicated in routing (`motion_mode_for`, `v3_conditions`), inferred again in engine (clones `EffectiveConfig` and overrides fields per event), and re-derived in tests. Emit one normalised value from routing (`EngineMode` enum or `EffectiveConfig::resolve`) plus an `OutputPolicy { quantum, round, cap_rule, skip_legacy_accel }`; move `Axis`/`InputSource`/mode to a neutral module. | `settings.rs:784-815`; `routing.rs:618-642,682-696`; `engine.rs:830-875`; audit fixes had to be mirrored in 2–3 layers. | **High / M** |
| P1-2 | **Remove dead "Physics-as-segment" model and write-only core state.** `Segment.physics` is only reachable via contradictory config/tests; `physics_progress_at`, `physics_cumulative`, `any_physics`/`batch_physics` cap branches, duplicate `target_total` assignment, `max_out_limit` (both branches 480), `last_source` (5 writes/0 reads), `_flags`, duplicate `cancel_pending`/`clear_batch`, 3× 20-field `PhysState` literals. Delete under the oracle/pending-clear tests; document the single state invariant. | `engine.rs:71,96-155,1523-1532,1557-1598,1653-1673,1783-1811,645,1361-1387`; ~120–150 lines. | **Med-High / S–M** |
| P1-3 | **Routing per-event cleanup + single stats owner.** Profile is resolved 2–4×/event (late `effective_profile_*` helpers re-run precedence because `overlay_profile` omits four profile fields); canonicalisation/`format!("{p}.exe")` re-done per lookup; `RouteFlags`, `profile_id/name` are test-only; dead `app_assignment_label`/`app_monitor_key`/`PassReason::code`; `touchpad_acceleration_factor` has no consumer; stats I/O has two owners (`StatsTracker` vs app `write_stats`) and `profile_switches` is never incremented. Overlay the four fields, canonicalise in `sanitize`, drop dead plumbing/fields, pick one stats owner. | `routing.rs:432,485-530,662-730,289-317,912-921`; `settings.rs:349-353`; `stats.rs:103-149`; `runtime.rs:401-405`; `ui/tabs.rs:829-831`. | **Med-High / M** |
| P1-4 | **UI model / sync / view split + tests.** `SmoothApp` has ~52 fields covering all tabs/dialogs, sync timers and caches; `tabs.rs` 1,792 + `dialogs.rs` 1,462 + `ui/mod.rs` 1,259 lines of immediate-mode code; zero `#[cfg(test)]` in `ui/`. Extract `ui/model.rs` (state + actions), `ui/sync.rs` (poll/save/unlock), pure helpers (`dialogs::simulate`/`AbState`, `tray_position`, `format_*`, `Tab::parse`, save state machine) with tests; move blocking save/poll off the frame thread or use a short lock timeout (UI currently can block up to 5 s on the mutex and 40–75 ms in poll retries). | `ui/mod.rs:55-115`; `tabs.rs`/`dialogs.rs`; 0 UI tests; `config.rs:580,681-702`; `config.rs:228-243,375-429`. | **High / M–L** |
| P1-5 | **Clean the runtime/UI seam + platform boundary.** Delete dead in-process UI events (`UiEvent`/`tx`; both receivers dropped, 5 sends are no-ops), `direct_save` event branches, write-only `ui_open_flag`, `ui_open`/`ui_mode`/`current_monitor`, `RuntimeStatus.tray_ok/tray_error`, `is_modifier_only` stub, duplicate `apply_runtime_file`; unify `run_ui_only`/`run_ui_child`. Move raw Win32 out of the app (`config.rs` hand-rolled `CreateMutexW`/`LockFileEx`/`Overlapped`, `runtime.rs` `OpenProcess`, `ui/mod.rs` window calls) into platform primitives or `windows` crate features. | `shared.rs:160-169,201,227`; `runtime.rs:303,335,701`; `config.rs:670-850`; `runtime.rs:381,1440`; `ui/mod.rs:1094`. | **Med-High / M** |
| P1-6 | **Windows manifest + PE resources.** None exists: no `.rsrc`, no VERSIONINFO, no exe icon (tray/window icons are runtime RGBAs), no manifest (`supportedOS`, `longPathAware`, `asInvoker`, `PerMonitorV2`; DPI currently depends on per-thread runtime calls). Add `build.rs` (`winresource`/`embed-resource`; windres works in the GNU env) + `.rc`/`.manifest` + `.ico`; verify `.rsrc` with objdump. | `find` → no `build.rs`/`.rc`/`.manifest`/`.ico` (only landing favicon); `platform/src/util.rs:55-65`; PE has 10 sections, no `.rsrc`. | **Med-High / S–M** |
| P1-7 | **Testing strategy.** Platform has 0 unit tests and its 2,014-line probe lives in `src/bin` (26 % of platform LOC) and needs an interactive desktop; app tests are Windows-only; oracle fixtures (2.4 MB) live outside the crate and are rebuilt from current `AppSettings::default()` (future default changes can perturb the baseline). Move probe to its own crate/`xtask`; move pure helpers (class/instance sanitisation, icon-id, path normalisation, shell lists, device keys) to cfg-free modules and unit-test them; freeze a `v1.41` oracle settings fixture; add a seeded deterministic pending/drain fuzz test; consolidate the 6 copies of the engine simulation loop. | `platform/src/bin/platform_probe.rs`; `platform/src/lib.rs:23`; `tests/support/mod.rs:28-49`; `oracle_*.rs`; `core` sim loops. | **Med / M** |

## P2 — worthwhile when touching the area

- **Event-driven wake alongside files** (keep JSON as truth): named per-config auto-reset event or cookie-gated tray post; UI write → runtime reload in <5 ms; runtime snapshot change → UI repaint; polls become 1–2 s safety nets and the 15 ms loop can become `MsgWaitForMultipleObjects`. This unlocks P0-4 fully; don't add sockets/COM.
- **i18n/settings hot path**: `t()` does up to 4 JSON tree walks + `String` clone per call (~480 call sites, re-run every frame); flatten each locale once into a map, return `&str`/`Cow`, parse `en` once; `settings()` clones the whole `AppSettings` per call (63 sites) → `Arc<AppSettings>` or narrow accessors. Keep embedded locales/fonts.
- **Module splits (mechanical, after P1-1/P1-2)**: `engine/{mod,phys,accel,legacy,policy,tests}` (tests are 37–55 % of engine/routing/settings files); `config/{paths,settings_io,lock,cookie,logging}` (config.rs is 1,730 lines mixing logging, IO, locks, merge, exports); `settings/{hotkey,process,migrate}`; `runtime/{loop,health,hook,ui_child,snapshot}`; `platform/apps.rs` (1,382 lines, 4 caches) into process/window, UWP, monitors/DPI, running-apps.
- **Release/build polish**: reproducible PE timestamp (`-C link-arg=-Wl,--no-insert-timestamp`); canonical artifact name + checksums; `dist/` is ignored and `cargo` emits `smoothscroll-app.exe` while install is `smoothscroll-native.exe`; make `--version` side-effect-free (currently creates config dir + `version.txt`); prune legacy cookie-0 tray APIs after moving the probe to the real API; conditional landing icon fetch (currently hits iconify on every build though 17 SVGs are tracked); docs stale refs (`platform-api.md` missing; NATIVE "38-check" vs 55; README `cargo test -p smoothscroll-core` after sourcing Windows env runs the Windows PE on stock WSL — use `CARGO_BUILD_TARGET= cargo test ...`).
- **Signing/auto-update**: not needed for personal use; no auto-update (no signing/rollback/surface). If distributed broadly: VERSIONINFO first, then Authenticode/Trusted Signing in release CI, winget/installer.

## Suggested order

1. **Day 1–2:** CI + fmt baseline + clippy-on-lib (P0-1), MSRV/toolchain/`--locked` (P0-2), panic profile (P0-3), idle/foreground gating + UI repaint cadence (P0-4), docs/release truth + remove broken supporters job (P0-5).
2. **Week 2:** manifest/resources (P1-6), runtime/UI seam + Win32 boundary cleanup (P1-5), non-blocking UI poll/short lock timeout, release workflow + tag.
3. **Week 3–4:** core resolved mode/config (P1-1) → dead physics model (P1-2) → routing/stat cleanup (P1-3); UI model/sync/view extraction with tests (P1-4); probe/pure-helper tests (P1-7).
4. **Later/optional:** event wake, i18n hot path, module splits, release polish.

## Measurements (HEAD `344040e`)

- **Code**: 24,310 Rust LOC — core 6,900; platform 7,700 (incl. 2,014-line probe); app 9,700 (UI ~5,500). Tests: core 81 unit + 174 vectors (70+104); app 31; platform 0 unit + 55 manual probe checks.
- **Deps**: Cargo.lock 277 packages; app normal graph 117 unique crates, 23 egui/winit/glow-related. Duplicates are all transitive eframe/winit (`syn` 2/3, `miniz_oxide`, `windows-link`, `windows-sys` 0.52/0.61); `windows 0.101` unified; unused deps/features: platform `serde`/`serde_json`, several `windows` features.
- **Binary**: 9,149,952 B (~8.8 MiB), PE32+ GUI, stripped, unsigned, no `.rsrc`, imports `msvcrt.dll` + `OpenGL32.dll`; runtime WS ~12 MB; UI child 78–103 MB while open.
- **Toolchain**: bundled rustc/cargo 1.100.1 (minimal profile, no rustfmt/clippy, no `rust-toolchain.toml`); `rust-version` claims 1.85 vs real 1.95; release build ~60–70 s.
- **Build/lint baseline**: `cargo fmt --all --check` fails (27 files, 364 hunks); `cargo clippy -p smoothscroll-core --all-targets` = 44 warnings; no Rust CI, no tags, CHANGELOG ends upstream 1.36.0.
