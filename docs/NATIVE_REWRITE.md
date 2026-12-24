# SmoothScroll Native — Rust implementation (v2.1.1)

A native Rust implementation of SmoothScroll for Windows: a tray runtime built
on a Win32 low-level mouse hook, `SendInput` wheel emission, tray icon, global
hotkey and a high-resolution / compositor pacer, plus an on-demand
`egui`/`eframe` settings UI. It keeps the v1.41 configuration format and the
Engine V3 motion engine.

This document covers architecture, feature coverage, motion-engine fidelity,
configuration compatibility, measured memory, end-to-end verification and
known limitations.

---

## 1. Why the architecture looks like this

The design targets a small resident footprint: the tray runtime stays around
12 MB working set / 2.3 MB private, and the UI runs in a child process only
while a window is open.

| Configuration | Resident memory |
|---|---:|
| Previous v1.41 build (Tauri + WebView2) | **~116 MB WS always** (38.7 MB main + ~77 MB WebView2 family) |
| Native runtime, tray-only | 11.7–12.1 MB WS / 2.3 MB private |
| Native runtime while settings window is open | 11.9 MB WS + UI child ~103 MB WS / 64 MB private |
| Native runtime while tray panel is open | 11.9 MB WS + UI child ~78 MB WS |
| After closing settings / tray panel | 11.9 MB WS / 2.3 MB private; UI child exited |

Measured on Windows 11, 3840×2160 @ 175 % scaling, `Get-Process`
`WorkingSet64` / `PrivateMemorySize64` (see §8 for the exact test runs).

Two facts shaped the final design:

1. **The UI is a separate, on-demand child process.** `winit` 0.30 forbids
   recreating an `EventLoop` in the same process (`EVENT_LOOP_CREATED` is
   process-global), and even after a UI thread exits the GL driver keeps
   ~55 MB of private pages mapped. A UI child process can be spawned for any
   settings/tray-panel request and simply exits when its window closes, so
   the OS reclaims all UI/GL memory and re-opening always works.
2. **The runtime is a plain Win32 process.** Its main thread owns only the
   tray/hotkey/hook/engine lifecycle; it never creates a window of its own
   (not even a hidden one) unless the UI child is requested.

### Process / thread map

```
smoothscroll-app.exe  (tray runtime, ~12 MB)
├─ main thread            tray icon events, hotkey events, foreground poll,
│                         settings-file reload, ui-runtime.json publish,
│                         spawns / reaps the UI child, debounced saves
├─ hook thread            WH_MOUSE_LL + Raw Input device tracking
│                         (platform::spawn_mouse_hook) — captures physical and,
│                         with --allow-injected, synthetic wheel events
├─ engine worker thread   routing decisions -> ScrollEngine::step -> SendInput
├─ pacer thread           high-resolution waitable timer or DwmFlush; idle-
│                         gated on a wake event, so it blocks (no DwmFlush /
│                         timer wakeups) unless a wheel is scrolling
├─ tray thread            hidden window + Shell_NotifyIcon, left/double/right
│                         click, tooltip, TaskbarCreated re-add, OpenSettings /
│                         Quit signals from other processes
└─ hotkey thread          RegisterHotKey + WM_HOTKEY -> hotkey event

smoothscroll-app.exe --ui-child …  (on-demand UI, ~78–103 MB WS, exits on close)
└─ main thread            winit event loop + eframe/egui (glow) on the process
                          main thread; reads/writes settings.json; polls
                          ui-runtime.json for current app / runtime status
```

### Runtime ↔ UI sync (no sockets, no COM)

* **UI → runtime:** the child writes `settings.json` atomically (debounced
  ~150 ms; flushed on close). The runtime polls the file mtime every 300 ms
  while a UI child is alive (events wake it immediately on saves) and
  reloads routing, global hotkey, tray tooltip and pacer mode. Tray-panel
  "Open Settings" switches the child's window in place; "Quit SmoothScroll"
  posts a new `TRAY_QUIT_MESSAGE` (`WM_APP+0x54`) to the tray host, and the
  runtime shuts down cleanly.
* **Runtime → UI:** the runtime publishes `ui-runtime.json` (current app
  process/display name, hook/hotkey status, pacer mode, OS reduce-motion) when
  it changes (checked at most every 300 ms while a child is alive). Tray
  left-click / global-hotkey toggles are saved to `settings.json` by the
  runtime; batch A also signals the UI child on settings save and settings
  reload, so the child updates immediately via its wake event while its idle
  fallback poll is 1 s (checks still gated at 220 ms on frames that run for
  other reasons). Both directions are verified
  end-to-end (§8).
* **Event wake (batch 4):** two named auto-reset events per config dir —
  `Local\SmoothScrollMainWake_<instance>` (runtime blocks on it; tray/hotkey
  threads and the UI child's save/quit signal it) and
  `Local\SmoothScrollUiWake_<instance>` (UI child waiter thread repaints; the
  runtime signals it after writing `ui-runtime.json`/`ui-request.json`). The
  main loop waits on the main event with a deadline computed from the next
  due timer (300 ms with a UI child; up to 1000 ms tray-only; dirty-retry
  deadline; clamped 1–1000 ms), so idle tray-only is ~1 wake/s and
  tray/hotkey/second-launch/UI-save wake immediately. The 300 ms file poll
  remains as the runtime fallback, and the UI idle fallback is 1 s; files and
  channels stay the payload and events are wake-only/coalescible.
* **Single instance:** a named mutex (`SmoothScrollNative`); a second normal
  launch posts `TRAY_SHOW_SETTINGS_MESSAGE` to the running tray host and exits.
* **Tray panel geometry:** the runtime passes the right-click cursor position,
  monitor work area and DPI (`--cursor/--work/--dpi`); the child computes the
  logical position, clamps to the work area and opens a 384×492 borderless
  always-on-top window. Closing on focus loss (`Escape` or `✕`) tears the child
  down; `--no-auto-close` is a test-only override.

Tray icon uses the app's 32×32 RGBA asset; app/UI icons use 64/128 px copies in
`assets/icons/`. Fonts are bundled Noto subsets, prepended to egui's default
family tail: Noto Sans CJK SC Regular + Bold (~570–580 KB each, 2,965 glyphs /
1,599 cmap codepoints covering the 14 embedded locales + UI symbols), Noto Sans
Devanagari Regular + Bold (~200–206 KB each; U+0900–097F, ZWJ/ZWNJ, dotted
circle, and every `hi.json` codepoint present in the upstream Deva font, full
GSUB/GPOS shaping), plus two tiny symbol/emoji subsets — Noto Sans Math (5.6 KB,
U+21BB `↻` for the Devices refresh button) and Noto Emoji (1.8 KB, U+1F3AE
`🎮` for Game Mode status). The symbol/emoji
subsets exist because egui's default emoji fonts (`NotoEmoji`,
`emoji-icon-font`) are gated behind `monochrome_emoji_fonts` (~740 KB), which
the app does not enable; the default tail (Ubuntu-Light, egui-icons, and any
compiled-in emoji fonts) still follows the bundled fonts in the Proportional,
Bold and Monospace families. The Noto Sans SC subsets are regenerated from
`.research/fonts/NotoSansCJKsc-{Regular,Bold}.otf` and the sorted
`.research/fonts/glyphs.txt` (append any new scanned codepoints there first):

```bash
python3 -m fontTools.subset .research/fonts/NotoSansCJKsc-Regular.otf \
  --text-file=.research/fonts/glyphs.txt --output-file=assets/fonts/NotoSansSC-Regular.ttf \
  --layout-features='*' --name-IDs='*' --name-languages='*'
# repeat with NotoSansCJKsc-Bold.otf -> assets/fonts/NotoSansSC-Bold.ttf
```

All bundled Noto fonts are SIL OFL 1.1 (see `assets/fonts/LICENSE-*.txt`), and
`scripts/check-font-coverage.py` verifies 0 uncovered non-ASCII codepoints
across `assets/i18n/*.json` and `crates/smoothscroll-app/src/**/*.rs` string
literals.

---

## 2. Repository layout

```
Cargo.toml                     workspace (4 crates), MSRV 1.95, release profile opt-level=3, fat LTO, unwind, strip
crates/smoothscroll-core/      platform-independent, heavily tested
  src/settings.rs              full v1.41 AppSettings schema (schema v3), profiles, hotkey parser,
                               sanitize, canonical process keys, default known games, single
                               built-in default feel + one-time preset migration; tests in settings/tests.rs
  src/easing.rs                exact frontend easing curves incl. Pulse a(kp)/a(k)
  src/mode.rs                  neutral EngineMode/OutputPolicy/EffectiveConfig resolution (single source)
  src/engine.rs                Legacy/Pulse + Engine V3 Physics/Adaptive, precision, reversal,
                               coast brake, flick momentum, high-res shaping, speed cap, quantisation; tests in engine/tests.rs
  src/routing.rs               input classification, per-app/monitor/profile resolution, V3 gating; tests in routing/tests.rs
crates/smoothscroll-platform/  all Win32: hooks, SendInput, tray, hotkey, pacer, app/monitor/device
                               queries, single instance, autostart, reduce-motion, open URL/folder;
                               pure text/classify/device_key modules + WakeEvent (text/classify/device_key also test on Linux);
                               apps/ split into window_process/monitor/uwp/running_apps
crates/smoothscroll-probe/     binary `platform_probe` (54-check on-Windows self-test; separate
                               crate so the platform layer stays a library and builds alone)
crates/smoothscroll-app/       binary `smoothscroll-app` (rename/copy to smoothscroll-native.exe if desired)
  src/main.rs                  CLI, panic logging, dispatch (runtime / ui-only / ui-child)
  src/runtime.rs + runtime/    tray runtime, event-wake loop, hook callback, settings reload, UI child spawn, snapshots
  src/engine_worker.rs         engine thread + diagnostics log
  src/config.rs + config/      paths, atomic load/save, corrupt backup + write lock, backup import/export, log, wake names
  src/shared.rs                runtime shared state + RuntimeFile snapshot
  src/i18n.rs                  embedded 14-locale flattened maps + native-only complements
  src/ui/{mod,theme,widgets,tray,logic,sync}.rs + ui/tabs/* + ui/dialogs/*  egui UI (pure logic/sync modules, per-tab and per-dialog files)
assets/
  i18n/{en,zh,de,es,fr,hi,id,it,ja,ko,pt-BR,ru,tr,vi}.json   recovered v1.41 translations
  i18n/extra-{en,zh}.json      native-only strings (V3 descriptions, backup, tray panel, onboarding, …)
  fonts/                       Noto Sans SC/Devanagari/Math/Emoji subsets + OFL licenses
  icons/                       app icon RGBA 32/64/128
docs/
  NATIVE_REWRITE.md            this document
  screenshots/                 Chinese UI screenshots (Scroll, V3, A/B, Apps, tray panel, onboarding)
  evidence/                    platform probe log + end-to-end run notes
  research/                    extracted app specification, engine-v3 findings, Windows toolchain notes
research/engine/               Oracle (Node) + 70 normal + 104 high-res golden vectors + generators
scripts/                       windows-env.sh, build-windows.sh, run-on-windows.sh (deploy + screenshot + memory)
```

---

## 3. What was preserved (feature coverage)

All eight settings tabs from the v1.41 UI are implemented:

* **Scroll** — master switch, current app row, animation easing toggle + curve
  picker + live curve preview, engine/pacing/runtime summary card. Quick-start
  style cards were removed; there are no presets anywhere in the UI. When
  Physics/Adaptive is active a note under the curve preview explains that the
  easing curve only applies to Legacy/Pulse modes.
* **Single built-in default feel (Xiaomi/HyperOS-like, style v4)** — the
  **Physics engine at Fine (`q=1`) precision**: `step=144 px`, animation
  `260 ms`, `max_velocity=20`, `acceleration_max=4`, horizontal smoothing +
  compositor pacing on. At 160 Hz one notch is spread over ~35 frames with a
  **7 px maximum step** (first frame 7 px), reaches 50 % at ~69 ms and 90 % at
  ~163 ms, and settles at ~231 ms. Because a new notch retargets the running
  physics state instead of starting a fresh ease-out, continuous scrolling
  ramps smoothly across notches (e.g. 2 notches 50 ms apart: 7 → 13 px/frame)
  instead of resetting to a 29 px step. See
  [docs/research/xiaomi-feel.md](research/xiaomi-feel.md) for the v1 Legacy
  experiment that still felt "一段段" (segmented), measurements and
  alternatives.
* **Style migration** — `style_default_version` is now 4. Version-0 configs
  whose four feel sliders exactly match one of the nine removed presets
  (Slow/Default/Fast/Snappy/Mac-like/Linear/Office/Design/Reading) are switched
  once to the built-in default on load/import; version-1 configs still matching
  the first preset-free default (Legacy 144/190/20/8, QuinticOut, Fine) are
  upgraded to the Physics default. Version 2 (Physics) is already current feel.
  Version 3 was a short-lived experiment that added a default
  `weixin -> Disabled (pass-through)` binding; because native WeChat scrolling
  did not fix the 公众号 list and made other WeChat pages feel worse than
  Physics, v4 removes that default binding again (`weixin` disabled only;
  a custom WeChat profile binding is kept, and a custom v3 feel keeps its
  binding: removal only applies when the config still matches the stock v3
  default). All apps, including WeChat, use the built-in Physics feel unless
  the user assigns a profile. Custom values and non-feel preferences
  (Shift+wheel, profiles, bindings, exclusions, hotkeys, autostart) are kept.
  The migrated file is written back with a log line (`old preset 'mac_like' ->
  built-in default`, `v1 Legacy default -> Physics 144/260/20/4`, or
  `removed WeChat pass-through (reverted to Physics)`).
* **Devices** — detected input devices (platform Raw Input), touchpad
  smoothing toggle / pixel multiplier / acceleration factor, per-device
  profiles (default / force enabled / bypass, step size, speed multiplier,
  reverse direction; keyed by `vid_…&pid_…`).
* **Advanced** — step size, animation time, max velocity, acceleration max,
  tail-to-head ratio, direction, horizontal smoothing/invert, Shift+wheel
  conversion, smooth zoom / zoom invert / zoom sensitivity, wheel output mode
  (smooth pulses / preserve whole notches / raw), screen-span normalization,
  max output speed cap, high-res soft-knee & stop grace; **Engine V3 card**:
  safety mode (`suspend_v3_motion`), motion engine selector
  (Legacy / Pulse / Physics / Adaptive), precision (Legacy 12 / Fine 1 / V3 12),
  responsive reversal, detent cadence, flick momentum, compositor/VSync pacing
  with live pacer status, reset V3; **A/B motion comparison** (single detent,
  repeated scrolling, reversal, accelerating flick; reference vs candidate,
  `include_advanced` switch, animated bars, first output / settle / net units /
  output rows).
* **Apps** — custom scroll profiles (create/edit/delete, all 22 profile fields,
  V3 options, in-use delete protection), monitor profiles, per-app and
  per-app+monitor assignments (assign dialog with running-app picker, manual
  process name, monitor selector, Disabled option, edit/remove), legacy
  vertical-to-horizontal app list, legacy excluded-apps list.
* **Game mode** — auto-disable toggle, live status for the current app, known
  games list (defaults from v1.41: League, VALORANT, CS:GO/CS2, Dota 2, Apex,
  R6, Fortnite, PUBG, GTA V, RDR2, Elden Ring, Cyberpunk, Witcher 3, Minecraft,
  javaw, Rocket League, Overwatch 1/2, WoW, FFXIV, Warframe, Factorio,
  Terraria, Stardew Valley, ETS2/ATS, Dishonored 2), add via running-app search
  or typed process name, remove.
* **Behavior** — auto-disable in Windows apps, force-enable all apps, Reduce
  Motion policy (Auto/Always/Never) with live OS status, global hotkey toggle
  + recorder (click and press a combo; Esc cancels; clear) with registration
  errors surfaced, start with Windows (real HKCU Run via platform), start
  minimized, tray icon ON/OFF state, theme (System/Light/Dark), language
  picker (14 locales), modifier passthrough (Ctrl/Alt/clear inertia), quick
  scroll modifier + multiplier, precise scroll multiplier, backup/restore,
  re-run onboarding, reset all settings.
* **About** — app identity, native badges, version 2.1.1, description, releases
  page, logs folder, backup/restore, "what's new", runtime status (hotkey, hook,
  pacer, profile, OS reduce motion), credits, re-run onboarding, reset.
* **Tray panel** — current app name + app profile selector + smoothing status,
  master toggle, start-with-Windows toggle, open settings, quit, hook status,
  hint. (Right-click the tray icon; closes on focus loss / Esc.)
* **Onboarding** — 2-step wizard: intro ("Get started") → try-it card → finish,
  with skip. Starting the preview applies the single built-in default feel (so
  re-running from custom settings previews the default truthfully); finishing
  marks `onboarding_completed_at`. Runs on first launch when that timestamp is
  absent; can be re-run from Behavior/About to restore the default feel.
* **Profile editor** — name, feel sliders, easing toggle/curve,
  Physics/Adaptive flags, precision, reversal, cadence, flick, direction,
  horizontal, vertical→horizontal, zoom options, shift/out modes, coast brake,
  speed cap, high-res fields.
* **Backup & restore** — export to a JSON path (default
  `<config>/backups/smoothscroll-settings-<ts>.json`), import with path input,
  overwrite confirmation, write-lock banner with "keep current & unlock" /
  "reset to defaults & unlock" (also reachable from the global banner).
* **Safety semantics** — atomic `settings.json` writes (tmp + rename), corrupt
  file backed up as `settings.corrupt-<ts>.json` with saves locked until the
  user unlocks/resets, newer-schema files loaded read-only with writes locked,
  unknown fields preserved (`extra`), append-only log at
  `<config>/logs/smoothscroll.log`, panic log (`panic.log`).
  `--version` prints only and is side-effect-free (no config dir, logs or
  marker file).

### Not implemented from the old app

* Network/update features: automatic updates, forced update, release
  announcements, donation/QR/support screens, macOS permission UI, Linux
  setup helpers. This is a personal Windows build; About links to the releases
  page instead.
* Tauri-specific bits with no native meaning: keyboard-shortcut cheatsheet,
  webview zoom, tray context menu (left click toggles; double-click opens
  settings; right click opens the tray panel, matching the old behavior).
* Device/OS quirks that remain platform limitations: elevated windows cannot
  be hooked without running elevated (UIPI), Raw Input touchpad detection is
  best-effort, and `vertical_to_horizontal_apps` is a legacy list preserved for
  compatibility.

---

## 4. Motion engine fidelity

`crates/smoothscroll-core/src/engine.rs` is validated directly against the real
v1.41 WASM engine: `crates/smoothscroll-core/tests/oracle_vectors.rs` replays
the 70 normal-input scenarios in `research/engine/vectors.json`, and
`crates/smoothscroll-core/tests/oracle_highres_vectors.rs` replays the 104
high-resolution-input (kind=1) scenarios in
`research/engine/highres_vectors.json`, both at the same step cadence and
comparing every per-step output and the total.

Latest results:

* **Normal input (`oracle_vectors`):** totals 70/70 exact, per-step rows 70/70
  exact.
* **High-res input (`oracle_highres_vectors`):** totals 104/104 exact,
  per-step rows 104/104 exact — soft-knee, stop grace, screen-span, adaptive
  forced Physics, legacy frame-clock decay, q=12 Physics baselines, cap budget
  tails and the overflow reset. The high-res path is reached by patching the
  wrapper's hardcoded input-kind byte in `oracle.js` (`SMOOTHSCROLL_HIGHRES=1`).

What is now reproduced from the WASM oracle (not fitted tables):

* **Physics integrator (`PhysState`) — exact retarget state machine.** The
  oracle re-initialises its profile on every same-direction event:
  * `V = clamp(max(2R/T_eff, min(b·D_new, cap)), 0, 28800)` where `R = -pos`,
    `b` is the f59 budget estimate, `D_new` is the current event's base target
    and `max_speed_px_s` clamps only the measured-velocity boost term (the
    average-speed floor `2R/T` is never clamped);
  * `t0 = min(clamp(1.5·gap_ms, 0.04, 0.12), 0.55·R / max(v_old, V))`;
    a cold first event (gap 0) uses the single-detent ramp
    `min(0.04, 0.275·T_eff)` instead;
  * `H = clamp(T_eff/10, 0.008, 0.02)`;
  * phase A ramps `v` from `v_old` to `V` with time constant `H` (constant
    when `v_old == 0`); after `t0`, exponential decay with
    `λ = 0.675 · v_ramp / (R − d_ramp)`, `v* = 0.65·v_ramp`, `a = v*·λ`; the
    final linear phase snaps `pos = 0` when zero is reached inside a step.
  * Retarget invariant `target += D_new; pos -= D_new`; emission cumulative
    `q·floor(1 + (D − q)·e/q)` with `e = (pos + D − 1)/(D − 1)` (or the q=12
    chunk formula), plus exact-boundary epsilon.
  * The f59 estimator is reset only on a **pending** reversal or gap ≥ 500 ms;
    a reversal after the old motion settled keeps the estimator, giving the
    measured `t0 = 0.55R/V` profile (`coast_physics_gap260_normal`).
* **`max_speed_px_s` cap — exact rate budget and drain tail.**
  * Rate emission uses the oracle's per-step budget accumulator (`+456`):
    `budget = carry + cap·dt/1000`; if desired output reaches
    `floor(budget)` it is clamped and `carry = budget − out`, otherwise
    `carry` resets to the `1.0` sentinel. This reproduces the single-cap
    8/8/9 pattern and the rolling 33/34 plateau without a phase offset.
  * After the natural motion reaches `pos = 0`, the un-emitted backlog drains
    geometrically: `out = q·max(1, floor(R·(1 − exp(−dt/45 ms))/q))` with
    `R = final_magnitude − emitted_abs`, capped by the same rate budget. This
    reproduces the measured ~225 ms settle tail (and the 1-per-step finish)
    row for row (`physics_rolling_12x50_cap4000_unit`, 419 rows).
* **Adaptive hand-off.** Pulse runs until a follow-up event arrives with
  `gap ≤ 100 ms`; the hand-off creates a Physics state with
  `target = ΣD_i`, `pos = −(target − pulse_raw)` (preserving the Pulse
  residual), initial `v = V`; subsequent events retarget with the Physics
  rules. All Adaptive vectors (`2×50`, `3×50`, `12×50`, flick) are exact.
* **Flick momentum.** Arms on the 4th accelerating event
  (`extra = min(0.25·D_burst, 360)`, animation-time gate, 5th-event
  quick/slow rules) and **applies when the burst has been quiet for ≥ 100 ms**
  — before that step's integration it adds the extra to `target`/`pos` and
  switches to exponential decay with `λ = 0.675·v/R`. Exact for flick
  on/off, non-flick and Adaptive+flick bursts.
* **Legacy/Pulse ring model and quantizer.**
  * Each segment carries its own ring entry: `rem` (`D − q` for the batch's
    first segment, full `D` for follow-ups), accumulated `elapsed_ms`
    (`+176`, repeated addition), previous eased progress `E_prev`; per step
    `E_new = ease(p)`, `δ = (E_new − E_prev)·rem/(1 − E_prev)` (or `rem` when
    the denominator vanishes), `rem ← rem − δ`.
  * Edge emission is a signed residual quantizer: the batch starts with a
    baseline `q` residual (one per first segment); `l = Σδ + residual`,
    `out = q·trunc(l/q)`, `residual = l − out` (output clamped ±480). This
    reproduces the f64 boundary behaviour at exact integer progress points
    (Linear `T=550`, `dt=1`, q=12 chunk boundaries, 3×/4×/12× rolling).
  * A legacy detent whose whole target fits one quantum (`D ≤ q`, e.g.
    `delta -10` at q=12) completes on its first step.
  * Final rounding when all segments finish uses
    `q·ceil(ΣD/q − 0.5)`; legacy acceleration keeps the measured recurrence
    (first two events unaccelerated, then
    `v = min(mv, 0.3·1000/gap + 0.7·v_prev·exp(−ln2·gap/200))`).
  * `suspend_v3_motion` (or any non-V3 route) forces the legacy engine:
    `QuinticOut`, legacy q=12 and animation easing, even when Physics/Adaptive
    and Fine precision were selected (`suspend_v3_forces_legacy`).
* **Engine V3 target distance (Physics / Adaptive / detent_cadence):** exact
  f59 budget estimator (`b_new = lerp(b_old, clamp(|notches|·1000/gap, 0, mv),
  1 − exp(−gap/80))`, `±11520`-notch accumulator, reset on gap ≥ 500 ms,
  mode change or timestamp regression, and on a pending reversal only); then
  `off = min(0.2·mv, 4)`, `x = clamp((b − off)/(mv − off), 0, 1)`,
  `D = rawD · (1 + x²·(clamp(am,1,20) − 1))` with `step ∈ [10,500]`.
* **Legacy `detent_cadence`** uses the same V3 targets while keeping legacy
  easing/ring emission; row-exact (`12×50` total −13069).
* **Coast brake / reversal / cancel-pending / ±480 per-step clamp / horizontal
  axes / reverse-wheel / ignored compat flags:** unchanged from the verified
  routing model; row-exact in all vectors.

Remaining approximations (outside the WASM oracle's observable surface):

* **High-res WASM motion math is verified, not approximated.** The earlier
  claim that high-res was unreachable was wrong: the wrapper hardcodes the
  input-kind byte (`arg1+9`) to 0, while the WASM already contains the full
  kind=1 path. `SMOOTHSCROLL_HIGHRES=1` in `research/engine/oracle.js` patches
  that constant to 1 in both `wasmengine_on_wheel` and `on_hwheel`; 104
  high-res golden vectors are now row-exact alongside the 70 normal vectors.
  Verified: the soft-knee velocity estimator
  (`v ← 0.3·(Δ/120·step)/elapsed + 0.7·v·e^(−0.693·elapsed_ms/200)` with
  >499 ms / reversal / non-high-res resets, factor
  `1 + min(boost,4)·v/(v+800)` before span), flick disabled and Adaptive
  forced to Physics on kind=1, screen-span factor
  `clamp(monitor_height_px/1080, 0.85, 1.35)` applied after the soft knee,
  legacy acceleration frame-clock decay (`e^(−0.693·dt/200)` per step, target
  recurrence using the event gap), the 300-unit stop-grace drain for
  legacy/cadence (`ExpOut` T=100, tail=5, rem=300, carry rules) and
  physics/adaptive (`PhysState` target=300 with v0 from the current physics
  velocity, t0/H/V formulas), the high-res pending-distance overflow reset
  (14400 physics/adaptive, 115200 legacy/cadence), and the `max_speed_px_s`
  per-step rate budget + 45 ms geometric drain tail for every motion mode.
  `high_res_threshold` is ignored entirely by the WASM (no engine field or
  parser slot); the settings/device-profile field is retained for compatibility
  only.
* **Host-only data mapping:** monitor-height sampling and the host's mapping
  to the span factor (`clamp(height/1080, 0.85, 1.35)`), input-source
  classification (touchpad/high-res/normal), hook/timer pacing, and process/
  monitor/profile routing are outside the WASM engine and are covered by
  routing/unit tests and Windows smoke testing rather than the oracle.
* **A/B comparison** in the Advanced tab runs this native engine twice on
  simulated events; it is a visual/behavioural comparison, not an oracle diff.

## 5. Routing & input behavior

`resolve_route` follows the v1.41 precedence: app+monitor > app > monitor >
global profile; Disabled (`__disabled__`) bindings pass input through; global
master switch off passes through; raw wheel output mode passes through; legacy
excluded apps, game mode known apps, Windows app auto-disable
(`force_enable_all_apps` override), per-device bypass/force, Shift conversion,
horizontal/tilt input (optional), touchpad smoothing/multiplier/acceleration,
Ctrl zoom handling, Alt precision, quick-scroll modifier, screen-span step
scaling, reduce-motion and V3 gating (`suspend_v3_motion`, engine timing,
precision/explicit V3, instant mode), and high-res soft-knee tuning.

Source classification: touchpad flag from the platform (Raw Input HID
touchpad), else non-multiple-of-120 raw delta → HighResWheel, else Wheel.
Injected events are passed through untouched unless `--allow-injected` is
passed; our own emitted events are marked with `WHEEL_MARKER` (`0x534D4F4F`,
`"SMOO"` in `dwExtraInfo`) and are always ignored by the hook to avoid feedback
loops.

---

## 6. Configuration compatibility

* Default config dir: `%APPDATA%\SmoothScroll\SmoothScroll\config` (same as the
  Tauri build). `--config-dir <path>` overrides for tests/portable setups.
* Schema v3 (`settings_schema_version: 3`), all v1.41 fields parsed and
  re-emitted in the same shape; unknown fields preserved via `extra`.
  The live v1.41 settings file was loaded successfully in UI and runtime tests
  (step 120, time 360, Pulse/Fine, compositor pacing, 30 known games, 14
  locales).
* Newer schema on disk: loaded and shown, automatic saves paused, banner with
  unlock/reset; corrupt file: backed up, defaults loaded, saves paused.
* Backup export/import accepts either a raw settings object or `{ "settings": … }`.
* Scroll statistics: removed in 2.0.0 (Stats tab, `stats.json`, reset IPC and
  `DailyStats`); runtime startup deletes legacy `stats.json` /
  `stats-reset.request` files.

---

## 7. Build & run

The workspace cross-builds from WSL2 (Ubuntu) to `x86_64-pc-windows-gnu`
using the self-contained toolchain described in `docs/research/windows-env.md`
and `scripts/windows-env.sh`.

```bash
source scripts/windows-env.sh
scripts/build-windows.sh             # release -> target/.../smoothscroll-app.exe + dist/smoothscroll-native.exe (sha256)
env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-core   # 98 unit tests + 174 vectors, Linux host
cargo test -p smoothscroll-platform --lib   # 24 platform tests (Windows; 9 pure also run on Linux host)
cargo test -p smoothscroll-app       # 119 app unit tests (Windows)
cargo build --release -p smoothscroll-probe  # -> target/x86_64-pc-windows-gnu/release/platform_probe.exe
# deploy/run helper (copies to E:\SmoothScrollTest\<name>, screenshots, memory, stops exact PID):
scripts/run-on-windows.sh target/x86_64-pc-windows-gnu/release/smoothscroll-app.exe --keep
```

On Windows with a Rust toolchain, `cargo build --release` also works directly
(MSVC or GNU); the release profile uses fat LTO, one codegen unit, strip, and
`panic = "unwind"` (so the `catch_unwind` guards around hook/tray/hotkey/UI
callbacks stay effective; +0.35% size vs thin+abort). The bundled toolchain is
pinned to 1.100.1 and the effective MSRV is 1.95 (eframe/egui 0.38.1).

`crates/smoothscroll-app/build.rs` embeds the PE resources: `app.ico`
(32/64/128 px, generated from the RGBA assets by `scripts/gen-app-ico.py`),
VERSIONINFO (2.1.1) and the manifest (`asInvoker`, PerMonitorV2,
`longPathAware`, supportedOS 7–11). It uses `windres` for the GNU cross build
(wrapping the available `gcc-posix` with `-E -x c` as its preprocessor) and
auto-detects `rc.exe` from the Windows SDK for MSVC; if neither is available
the build warns and links without resources. Verify with
`objdump -h` (`.rsrc`) and PowerShell `(Get-Item exe).VersionInfo` /
`ExtractAssociatedIcon`.

Reproducible PE: `build.rs` passes `-Wl,--no-insert-timestamp` (GNU) or
`/Brepro` (MSVC), so two builds of the same tree are byte-identical (verified:
timestamp `Thu Jan 1 08:00:00 1970`; two consecutive fat-LTO builds produced
the same SHA-256). `scripts/build-windows.sh` copies the app to
`dist/smoothscroll-native.exe` and prints the hash.

### CLI flags

| Flag | Purpose |
|---|---|
| `--config-dir <path>` | Override config directory |
| `--show-settings` | Open settings on launch (normal runtime; second instance signals the running one) |
| `--minimized` / `--tray-panel` | Start in the tray / open the tray quick panel |
| `--no-single-instance` | Skip the single-instance mutex |
| `--allow-injected` | Accept synthetic wheel input (test/CI; marker events still ignored) |
| `--topmost` / `--no-auto-close` | Keep test windows visible / disable tray focus-loss close |
| `--ui-only` | In-process UI preview: no hook, tray, hotkey, pacer or child process |
| `--tab <scroll\|devices\|advanced\|apps\|gamemode\|behavior\|about>` | Jump to a tab (screenshots) |
| `--scroll <px>` | Initial settings scroll offset (screenshots) |
| `--ui-child` + `--cursor/--work/--dpi` + `--parent-pid` | Internal: UI child spawned by the runtime; watchdog closes it if the parent runtime dies |
| `--version` | Print version to stdout; side-effect-free (no config dir/logs/version file) |

---

## 8. Verification performed

**Core tests — 98 unit tests + oracle vector suite pass:** settings
defaults/sanitize/hotkeys, profile resolution & assignments, input
classification, V3 gating, easing curves vs frontend values, default-style
migration (old presets, v1 default, v3 WeChat pass-through revert custom/stock, custom), Legacy/Pulse single & multi
vectors, acceleration totals, reversal,
coast brake, precision/whole-notch, instant mode, speed cap, Physics
single/rolling/two-detent, Adaptive (incl. 101–104 ms gaps), cold-D≤q
termination, factors < 1, MAX_STEP clamp, same-frame coalescing, reset; plus
`tests/oracle_vectors.rs` replaying all 70 normal-input WASM vectors
(**70/70 totals, 70/70 traces exact**) and `tests/oracle_highres_vectors.rs`
replaying all 104 high-resolution-input vectors (**104/104 totals, 104/104
traces exact**; see `docs/evidence/oracle-vector-report.md`).

Core cleanup/extra tests (batch 3): single resolved mode/policy in
`crates/smoothscroll-core/src/mode.rs` (`EngineMode`, `OutputPolicy`,
`EffectiveConfig::resolve`; routing/engine/tests no longer re-derive or
per-event clone the effective config), dead physics-as-segment model and
write-only state removed, profile overlay/canonical lookup cleanup, frozen
v1.41 baseline fixture
(`tests/fixtures/v1_41_baseline_settings.json`), and a deterministic seeded
pending/drain fuzz test (60 random scenarios across Legacy/Pulse/Physics/
Adaptive/WholeNotch/Twelve/cadence; drains within 5000 steps, idle
afterwards, bounded non-zero total).

Batch-4 structure: engine/routing/settings inline tests moved to
`src/{engine,routing,settings}/tests.rs` (production files 1689/541/1176
lines); `ScrollEngine::on_wheel` is 5 args (no unused `RouteFlags`); process
list matching (`is_game`/`is_excluded`/`is_discrete_wheel_app`/
`converts_vertical_to_horizontal`) is allocation-free with an equivalence
test matrix; engine test `run`/`run_eff` share one loop.

**Platform probe — 54/54 checks pass** (release, `docs/evidence/platform-probe.log`,
desktop unlocked, production runtime stopped); `--pacer-only` passes 5/5
(`docs/evidence/pacer-gate-probe.log`; idle 0 ticks, 160 Hz wake, 0 late ticks,
stop 0 ms, forced compositor failure → timer → compositor retry). The full probe
now refuses to run while any tray host window exists (default or
`SmoothScrollTrayHostNative_<instance>`):
monitors/DPI/work area/refresh (160 Hz, 168 dpi), cursor/foreground/
under-cursor/running-apps/UWP resolution, 3 input devices, tray add/click
timing/double-click/right-click/tooltip/OpenSettings/stop, single-instance
acquire/release/signal, hotkey register/duplicate/invalid/swap/restore/disable/
re-enable/real injected WM_HOTKEY, pacer timer (58 Hz) and compositor
(160 Hz), `emit_wheel_post`, hook capture/swallow/stop/reinstall, injected
marker detection, hook activity count for non-wheel cursor moves, tray cookie
accept/ignore paths, random icon-id callback validation, per-instance tray
class isolation, display/power notification events, hook liveness probe
(diagnostic same-position marker move, no wheel emitted) and slow-callback telemetry, and
slow-double-click suppression.

**Platform unit tests — 24/24 pass on Windows** (`cargo test -p
smoothscroll-platform --lib`), **9/9 pure tests also on Linux host**
(`env -u CARGO_BUILD_TARGET cargo test -p smoothscroll-platform --lib`):
named-mutex acquire/timeout/release, file-lock
contention/timeout, `process_alive` (self/0/absent), best-effort
foreground/window helpers, and pure helpers for tray window-class
sanitisation, random icon ids, ASCII case-insensitive path matching,
autostart exe-path normalization, shell/builtin app classification, device
key helpers (VID/PID/hardware prefix), the same-position probe-move
coordinate round-trip (truncating and rounding inverse mappings for
single/multi-monitor layouts), and WakeEvent (unnamed/named,
signal/wait/timeout, main-wake install/signal). Platform modules
`text`/`classify`/`device_key` are always compiled; `apps.rs` split into
`apps/{mod,window_process,monitor,uwp,running_apps}`; unused platform
`serde`/`serde_json` deps removed.
**App unit tests — 111/111 pass** on Windows: settings load/save/merge/lock
(including short-timeout WouldBlock), poll two-tick corrupt handling,
write-lock/migration, i18n, runtime PID helpers, plus 31 UI logic tests
(tray placement, theme, accelerator keys, sync state machine, request
helpers, A/B simulation) extracted into `ui/logic.rs`; UI sync
methods moved to `ui/sync.rs`. Batch-4 additions: 10 i18n flatten/equivalence
tests, 9 runtime/config/wake tests (idle/UI wait deadlines, dirty retry,
named separate wake channels, wake names), settings
`Arc<AppSettings>` cache, flattened i18n maps, `--version` side-effect test,
`ui/dialogs/` split into per-dialog modules; tests cover the
Raw-Input-vs-hook liveness tracker (idle, coordinated input, ordering race,
single missed physical event, raw-only ticks, hook-only injected activity) and
the UIPI/unknown-foreground pause (`hook_liveness_paused`).
Event-wake live smoke: idle CPU
0 s over 8 s; second launch → UI child spawned 165 ms; forwarded request
applied 136 ms; close removed `ui-*.json`, runtime stayed alive.

Batch-5 legacy sweep: `landing/` (upstream Tauri site), `.github/`
(workflows/issue templates/funding), root `package.json`/`pnpm-lock.yaml`/
`commitlint.config.js` removed (`research/engine/package.json` keeps the
oracle ESM); cookie-0 tray wrappers and app fallbacks removed (probe checks
wrong-cookie vs matching cookie; 54/54); `touchpad_acceleration_factor`
dropped from `AppSettings` + all 14 locale files; the retired scroll
statistics data (`stats.json`, `profile_switches`) was later deleted by
`config::drop_legacy_persisted_keys` (see the stats-removal note below).
Final deployed hash `f1e5d6fc…` (see audit §11).

Batch-A performance pass: (a) Advanced A/B uses cached-input equality, an
80 ms slider coalesce, borrowed `SimResult`s and immediate Play repaint
(+5 `ab_state_*` tests); (b) runtime settings save/reload signal the UI wake
event, idle fallback poll 220 ms → 1 s with relaxed About/Settings/tray
schedules (toasts/onboarding stay 250 ms, A/B
playback 16 ms); measured idle UI CPU 0.047 s/6 s → 0.031 s/10 s, hotkey
toggle → UI reload ~245 ms incl. 60 ms chord, UI visible 54 ms, forward
136 ms; (c) hook path moves `AppTarget` instead of cloning, `read_modifiers`
queries 3 keys, `note_raw_input` tries `RID_HEADER` then falls back to the
4 KiB `RID_INPUT` buffer, and `motion done` is trace-only (normal mode has no
engine-thread file I/O at burst end). App adds 5 A/B + 2 wake-gate tests.
Probe 54/54 + pacer 5/5; final deployed hash
`36828179…` (see audit §12).

Batch-B performance pass: (a) hook path — `TARGET_CACHE` returns
`Arc<AppTarget>` keyed by root HWND + monitor HMONITOR with 800 ms TTL and
root-PID validation (`app_under_point_arc`; zero String allocs on hit),
`RawWheelEvent.target` is `Option<Arc<AppTarget>>`, `RouteDecision` no
longer copies `process_name` (`WheelJob.target` carries the Arc to the engine
worker), `canonical_process_key_cow` avoids allocation for canonical lowercase
names, and device tracking (`LAST_DEVICE`/`HANDLE_CACHE`) is hook-thread-local
with `Arc<str>` keys; `foreground_window_hwnd()` added; (b) runtime —
`RwLock<Arc<AppSettings>>` with writers swapping a freshly built Arc outside
the lock, UI-open cadence 150→300 ms (tray-only 1000 ms unchanged),
`RuntimeFile` equality skip (no JSON when unchanged; one serialization on
write), foreground resolution cached per HWND for 5 s; (c) UI — 261 `t_ref` call
sites (plus dead unused theme array removed), 5 s cached monitor list for
Apps/Assign, background worker caches (10 s TTL, 180 ms repaint until
populated) for Game Mode running-apps and Devices input-devices; dialogs keep
synchronous on-open lists. Core +2 Cow/fallback tests (98); app +7
runtime/shared + 6 cache/refresh tests (106). Final deployed hash `06a24d27…`
(see audit §13).

Batch-C cleanup: (a) core ring modes fold finished inert segments into one
done-accumulator (`compact_finished_segments`, prefix-only, preserves
left-to-right summation and batch-open/pending/cap invariants; inert only
after the normalized-curve ulp residual is flushed) — long rolling bursts
stay `len <= 8–12` instead of growing with event count; +3 tests (101) and
174/174 oracle rows plus a 1,080-scenario differential harness; (b) platform
skips `TARGET_CACHE`/`CORE_CACHE` for UWP frame-host roots (re-resolves
validated child; +5 tests → 23), and `LAST_DEVICE` seed + `HANDLE_CACHE`
generation invalidation preserve touchpad state across hook reinstall and
device re-enumeration; (c) runtime logs go through a background batched
logger (`log_async`: 100 ms/16 KiB batches, bounded 2048-line queue with drop
counter, rotation per batch, `flush_log` on runtime/UI-child/process exits;
sync `append_log_line` kept for tests); (d) Assign/Excluded dialogs use the
background running-apps cache with loading hint + stale-while-refresh
(+4 tests); (e) fonts add Noto Sans Devanagari Regular/Bold + Noto Sans Math
(`↻`) + Noto Emoji (`🎮`) subsets; `scripts/check-font-coverage.py` reports
1,471 unique non-ASCII codepoints, 0 missing (see audit §14). Final deployed
hash `224b18c8…` (see audit §15). Deliberately retained: synchronous UI
settings save (atomic merge/close correctness; failure-path only) and
per-call-site font-size consolidation (measured <1 MB and not visually
verifiable while locked).

Idle-wheel fix (included in the v2.0.0 tag, 2026-12-20): the previous idle
liveness probe injected a
net-zero `+1`/`-1` marker wheel pair after 5 s of no hook events and every
30 s thereafter (`SendInput` + `WHEEL_MARKER`). Full-screen video players
that map the wheel to volume — e.g. Bilibili full screen — acted on each
pair (repeated volume OSD/adjustments with the mouse stationary), and any
`SendInput` probe resets the Windows idle timer (`GetLastInputInfo` went back
to ~0), so an idle runtime could keep the desktop awake. The runtime no
longer injects any input for hook health: `raw_mouse_activity_count()`
(platform Raw Input, `RIM_TYPEMOUSE` with a real device handle; injected
`SendInput` has a NULL `hDevice` and is ignored; touchpad HID contacts are
`RIM_TYPEHID` and ignored) is compared with `hook_event_count()` by a
two-tick `RawHookTracker` in `runtime/health.rs`. A physical Raw Input tick
without hook callbacks is only `Suspect` (Raw Input and low-level hook
delivery are independent and can straddle a health tick); the next tick
reinstalls only if the hook count still has not advanced (covers a single
wheel-only scroll with no cursor movement). Cursor-movement stall detection
and the 5 s reinstall cooldown remain. The diagnostic
`probe_mouse_hook_alive()` (probe/tests only) now sends one absolute
same-position mouse move with `WHEEL_MARKER` — ceiling-normalized virtual
desktop coordinates so the cursor stays on the same pixel on single- and
multi-monitor layouts; `mouse_hook_proc` swallows the injected marker
`WM_MOUSEMOVE` before any window sees it while still counting the callback.
No wheel is emitted. Verification: platform **24 Windows tests** (+1
coordinate round-trip) / 9 host-pure; app **119/119** both thread modes at
that revision (+1 tracker test; 111/111 after the stats removal below); full
probe **54/54**, pacer **5/5**; idle listener saw
**0 wheel events over 45 s** (old build: `+1`/`-1` at 5 s and every ~30 s);
`GetLastInputInfo` idle time advanced monotonically ~5 s per 5 s sample over
45 s instead of resetting at the probe; runtime stayed alive with no
reinstall/slow-callback logs. Release **9,725,440 B**, SHA-256
`57a4f2a84d6f3e4192f729ae13911f24f75dd0e69752ec0b4683ffb8b6599d7e`,
deployed to `E:\SmoothScrollRust\smoothscroll-native.exe`, PID **31860**;
see audit §16.

2.0.0 re-release (2026-12-20, same tag): user-facing copy now names the native
Rust build directly — About/tray badge `Native Rust · Single exe` /
`原生 Rust · 单文件`, About body describes the native runtime, `--version`
prints `SmoothScroll 2.0.0 (native Rust)`, the Releases button and locale
`homepage_url` values point to `Mr-ZeLong/SmoothScroll`, and the credits line
no longer uses "rewrite / not affiliated" wording. Hook-liveness detection
also pauses for an elevated or unresolved foreground window: UIPI keeps
`WH_MOUSE_LL` from receiving input aimed at a higher-integrity window while
Raw Input and the cursor still move, which had produced false
"physical mouse input observed but hook_event_count stayed ..." reinstalls
around elevated windows. `hook_liveness_paused` + re-baselining; +1 test
(app 119 at that revision; 111 after the stats removal below). Release
**9,725,440 B**, SHA-256
`57a4f2a84d6f3e4192f729ae13911f24f75dd0e69752ec0b4683ffb8b6599d7e`,
PID **31860**.

Scroll-statistics removal (2026-12-20, same tag): the entire scroll-statistics
feature was removed — the Stats tab and its sidebar entry, `stats.json`
load/save/rollover/reset, `stats-reset.request` IPC, `Shared` stats state and
`record_output*`/`record_notch` hooks, engine-worker stats recording and
day-check, `ui/logic.rs` stats formatting, the core `DailyStats` module, and
the `stats`/`tabs.stats`/`native.stats_reset*` strings in all 14 locales
(`--tab stats` now falls back to Scroll). Runtime startup's
`drop_legacy_persisted_keys` also deletes legacy `stats.json` /
`stats-reset.request` files. On Windows the old live `stats.json` and the
`config\backups\stats-before-reset-20261219.json` backup were removed;
production config now holds only `settings.json`, logs, `runtime-cookie` and
`backups\old-tauri-20261219\`, and a `--ui-only` scratch run wrote only
`logs/`. Verification: `cargo fmt --check` + workspace check clean; core
**98** (+174/174 vectors); platform **24** Windows / 9 host-pure; app
**111/111** both thread modes (119→111: removed 2 shared stats tests, 2 config
stats tests, 1 runtime stats test, 4 UI logic tests, 1 legacy test replaced by
2 cleanup tests); two reproducible fat-LTO builds **9,649,152 B**, SHA-256
`3dd2230d5e46d2152c1502a3f51d6ff225f51bc29595a4afd598070f08160013`;
deployed to `E:\SmoothScrollRust\smoothscroll-native.exe`, PID **31724**;
live `--tab stats` opened the Scroll tab and the sidebar showed no Stats entry.

Version number iteration (2026-12-20): the earlier changes were re-published
under the existing `v2.0.0` tag, so the version string had stayed at 2.0.0.
The workspace version is now **2.1.0** (Cargo workspace, About page,
`--version`, Windows VERSIONINFO, README release link); the release is
published as a new tag/release **v2.1.0** while `v2.0.0` remains the previous
release. Builds: **9,649,152 B**, SHA-256
`fea5885a184e5c12aaf2232907498949494f54b3c6dacf8b9ae3b17669fe7d95`; two
reproducible fat-LTO builds; deployed to `E:\SmoothScrollRust\smoothscroll-native.exe`,
PID **12364**; `--version` → `SmoothScroll 2.1.0 (native Rust)`; app
**111/111**, core **98** + 174/174 vectors, platform **24** Windows / 9
host-pure.

Re-issue 2026-12-24 (same `v2.1.0` tag): bundled Noto Sans SC subsets now cover
`占` U+5360 / `闲` U+95F2 (`check-font-coverage.py` 0 missing; 2,965 glyphs /
1,599 cmap codepoints); the bundled toolchain now includes rustfmt/clippy and
`setup-windows-build.sh` detects them from real toolchain binaries; docs were
refreshed for the cleaned toolchain. Release build **9,649,664 B**, SHA-256
`ab661c0af5911a8edb37bc252a1da4fc49fee86624f96a3c6760f0473f0585c8`,
redeployed to `E:\SmoothScrollRust\smoothscroll-native.exe`, PID **7464**;
`--version` → `SmoothScroll 2.1.0 (native Rust)`; the GitHub `v2.1.0` release
asset was replaced and its tag moved to include this fix.

Version-stamped release 2.1.1 (2026-12-24): same fixes as the re-issued
`v2.1.0` tag, now with the workspace/app version bumped to **2.1.1** (Cargo
workspace, `Cargo.lock`, About page, `--version`, Windows VERSIONINFO, README
release link). Release build **9,649,664 B**, SHA-256
`39a2fc45ede16aa9a46d4b85961c07ca2affe0bd05f30dfca7a4b0db4133891c`;
deployed to `E:\SmoothScrollRust\smoothscroll-native.exe`, PID **33104**;
`--version` → `SmoothScroll 2.1.1 (native Rust)`; `v2.1.0` remains the previous
release.

The app crate has no `windows` dependency or raw Win32 FFI: settings lock,
`process_alive`, `allow_any_foreground` and window activation call the
platform crate; only `raw-window-handle`/`winit` remain for the egui window.

**End-to-end on Windows** (real `smoothscroll-app.exe`, deployed build,
injected wheel into a purpose-built `WM_MOUSEWHEEL` target named `cs2.exe` so
the still-installed old SmoothScroll's game-mode bypass keeps it out of the
way; old install was never modified):

| Test | Result |
|---|---|
| Single notch `-120` through full pipeline (hook → routing → engine → SendInput → target), Linear, step 144, 160 Hz timer | Target received **−144** total across **35 frames** over 227 ms (first chunk −2, mid −4/−5, last −1) |
| Same with compositor pacing (`DwmFlush`) | Target received **−144** across 16 frames over 234 ms (DWM composed at ~60 Hz in this session; total/tail preserved) |
| Global hotkey `Ctrl+Alt+Shift+F12` toggles smoothing | App log `toggle smoothing -> false`; `settings.json` `enabled=false` saved |
| Wheel while disabled | Hook sees event, `not captured pass=Some(Disabled)`; target receives raw `-120` single event |
| Runtime → UI child sync | After hotkey toggle, UI child log `ui child loaded settings from runtime` |
| UI child → runtime sync | Clicking the hero toggle in the child UI: child log `ui child saved settings enabled=true`; runtime log `settings reloaded from disk` |
| Onboarding on fresh config (UI preview) | Fresh config auto-opened the 2-step wizard in `--ui-only`; "Get started" applied the built-in default (step 144, time 260, vel 20, accel 4, Physics, Fine, horizontal smoothness, compositor pacing) and switched to the try-it card; "Looks good — finish" closed the wizard and showed Saved. (`--ui-only` previews do not persist by design; the real UI child saves through the same `patch` → direct-save path already exercised by the hero toggle.) |
| Old preset config migration (v0) | The live pre-preset config carrying Mac-like values (100/500/15/6) + `Pulse` was loaded with `--ui-only`, migrated once to 144/260/20/4 Fine Physics, saved with `style_default_version=2`, and logged `old preset 'mac_like' -> built-in default`; `enabled=false`, Shift=ConvertToHorizontal and exclusions were preserved |
| First-default migration (v1) | The live config still on style v1 (144/190/20/8, Fine, QuinticOut) — with Physics + flick/cadence/reversal toggled during manual testing — was upgraded on startup to Physics 144/260/20/4, those experimental toggles cleared, saved with `style_default_version=2`, and logged `v1 Legacy default -> Physics 144/260/20/4`; `enabled`, Shift and all other preferences were kept |
| Idle pacer gate (`--pacer-only`) | Compositor: 0 ticks / 350 ms idle, 56 ticks after `active=true` + wake (160 Hz), 0 late ticks after `active=false`, stop 0 ms. Timer: 0 idle ticks, 20 ticks / 350 ms active (60 Hz), 0 late ticks, stop 0 ms. 4/4 PASS |
| New default through the full pipeline (160 Hz compositor, Windows 11) | A scratch runtime loaded a copy of the migrated config with `--allow-injected`; one notch logged `wheel raw=-120 ... step=144 q=1 mode=Physics` and `motion done total=-144 frames=35`; two notches 61 ms apart logged `total=-326 frames=45` with no per-notch velocity reset; matches the oracle trace (35 frames, 7 px max step, 231 ms settle). Install location is `E:\SmoothScrollRust\smoothscroll-native.exe` (as in this run). |
| Audit hardening live smoke (scratch runtime, custom config dir) | Own window: injected wheel over the scratch settings child logged `not captured pass=Some(OwnWindow) target=smoothscroll-audit.exe`; OpenSettings forwarded to live child; parent-death watchdog closed the child; custom-dir runtime skipped HKCU reconciliation and Run stayed on production. Logs: `docs/evidence/audit-*.log` |
| Tray panel + Quit | Runtime 11.9 MB, tray child 78.4 MB; clicking Quit → log `tray quit requested`, clean `shutdown complete`, both processes gone |
| Single-instance + lazy UI memory | Tray-only 11.8 MB WS / 2.3 MB private → second launch opens UI child 103.3 MB WS / 63.8 MB private (runtime stays 11.9 MB) → close child → runtime 11.9 MB, child gone → second launch opens a new child 103.4 MB → close → runtime 11.9 MB, child gone |
| Profile editor dialog smoke | Apps → Create profile rendered the full editor (name, all sliders/V3 options, scrollable) without crash; child alive at ~106 MB |
| Autostart reconciliation | Migrated `start_with_os=true` with no `HKCU\...\Run\SmoothScroll` value (old install removed): launching the runtime wrote `"E:\SmoothScrollRust\smoothscroll-native.exe"` and logged `autostart: enabled HKCU Run -> current exe`; stale entries are removed when `start_with_os=false` |

**UI screenshots** (`docs/screenshots/`, captured at 175 % scaling with the
real migrated v1.41 config in Chinese, plus fresh-install onboarding in
English): Scroll (no quick-start presets), Engine V3 card, A/B comparison, Apps,
tray panel, 2-step onboarding. Refreshed from the 2.1.0 build (seven-tab
sidebar without Stats, `Native Rust · Single exe` / `原生 Rust · 单文件`
badge, v2.1.0 footer); `scripts/win-capture.ps1` now sets PerMonitorV2 DPI
awareness so the crop rect matches the physical desktop.

**Not exercised live (code reviewed/unit-tested only):** write-lock banner
unlock/reset clicks, backup export/import via UI clicks, profile save/delete
and app-assignment dialogs beyond rendering, game-mode add/remove, hotkey
recorder key capture, elevated targets, real touchpad gestures, physical tray icon
clicks (tray events were verified by the platform probe; runtime left-click
toggle logic was exercised through the global hotkey and quit was exercised
through the tray panel), and DWM-unavailable fallbacks.

---

## 9. Known limitations / notes

* **Windows-only.** macOS/Linux support from the original project was not
  ported (not required). The core crate and its tests remain portable.
* **Do not run alongside the installed Tauri build.** Both install a
  low-level wheel hook and the default hotkey (`Ctrl+Alt+S`); the native
  runtime's default config is in the same folder, so keep the old app closed
  when trying this build. Two hook-based smoothers would double-process input
  (the old app's emitted events are ignored by our marker, but its hook and
  hotkey still compete).
* **Elevated windows** cannot be captured/injected from a non-elevated
  process (Windows UIPI). Run elevated if needed.
* The UI window is a child process; when settings are open, tray icon
  double-click/single-click still toggles smoothing. Re-open requests (second
  launch, tray double-click) and tray-panel requests while the child is alive
  are forwarded through `ui-request.json`; the child applies them and activates
  its window. The child is tied to the runtime by a `--parent-pid` watchdog.
* Tray icon click behavior mirrors v1.41: left click = toggle, double click =
  settings, right click = quick panel.
* Settings writes from the UI are debounced 150 ms and flushed on close; the
  runtime is woken by the event and otherwise falls back to its 300 ms poll.
  Tray-panel actions take effect on the
  same cadence. Settings writes are atomic (unique temp + retries), but the
  runtime and UI child remain two separate whole-file writers; a hotkey/tray
  toggle racing a dirty UI edit can still be last-writer-wins (see audit §3).
* **WeChat 4.x 公众号 / official-account list can still feel stepped.** Engine
  traces for WeChat are clean (Physics, `q=1`, continuous retargeting), and a
  trial native pass-through (`weixin -> Disabled`) did not fix that list while
  making other WeChat pages feel worse than Physics; it was reverted in style
  v4. WeChat now uses the same built-in Physics feel as every other app. If
  needed, a WeChat-specific profile can be assigned in Apps with a different
  `animation_time_ms` / `step_size_px`; see `docs/research/xiaomi-feel.md` §6.
* **Idle pacer = no background DWM requests.** The first native build ran the
  compositor pacer's `DwmFlush` loop 160 times/s even with nothing scrolling.
  Real use showed system-wide micro-freezes (typing, cursor, clicking apps)
  that disappeared when the runtime was stopped; the pacer is now idle-gated
  on an auto-reset wake event signalled by the engine worker and performs zero
  `DwmFlush`/timer wakeups outside active motion. Wake-create failure falls
  back to 25 ms active polling (never continuous `DwmFlush`); stop is bounded
  to 2 s and detaches a thread stuck in `DwmFlush` (locked/idle desktops make
  `DwmFlush` take 205–267 ms per call).
* **Full audit and remaining risks.** See
  `docs/research/audit-2026-12-19.md` for all findings. A second pass added:
  cross-process settings lock + diff/merge (runtime toggle vs UI save),
  cookie-gated tray SHOW_SETTINGS/QUIT messages, hook activity counter +
  silent-drop reinstall + lock/unlock refresh, display-refresh polling and
  pacer restart, timer→compositor retry, hotkey-change-only
  re-registration, uninstaller, user-profile install
  (`E:\SmoothScrollRust`, folder ACL restricted to SYSTEM/Administrators/user), old-Tauri
  backup/removal and test-dir removal. Remaining known
  limitations: merge falls back unlocked if the mutex cannot be created;
  hook cold path still does lightweight lookups; silent-drop detection now
  uses physical Raw Input activity vs hook callbacks (no synthetic input while
  idle; see the idle-wheel fix below / audit §16 — the former ±1 wheel probe
  was replaced because full-screen video players acted on it); tray callback messages
  are now icon-id validated and SHOW/QUIT cookie-gated, while tooltip/
  TaskbarCreated remain harmless fixed messages; display/session/power
  notifications are event-driven (WTS dynamic load best-effort) with polling
  fallback; whole-notch rolling now preserves input notch count without
  acceleration (legacy compatibility output); tiny same-frame micro-delta
  middle rows remain approximate (totals/first rows exact; WASM ramp/decay
  for in-frame micro-deltas not fully reverse-engineered); WeChat 公众号
  remains WeChat's own behaviour; `scripts/uninstall.ps1` and run scripts were
  exercised in isolated E2E (not CI); physical Raw Input cannot be synthesized
  in the agent session, so the live Raw-only mismatch path is covered by unit
  tests plus real-use confirmation rather than an automated end-to-end drive.
* The A/B panel is a simulation in the UI process; it does not capture live
  input or persist anything.
* **All 174 golden vectors are now row-for-row exact** (70 normal + 104
  high-resolution; totals 174/174, per-step traces 174/174), covering
  Physics/Adaptive retargeting, flick, the `max_speed_px_s` rate budget and
  45 ms drain tail, the legacy/Pulse ring quantizer, reversals, coast brake,
  cap/q12 boundary cases, horizontal axes, `suspend_v3_motion` fallback, and
  the high-res kind=1 paths (soft-knee, stop grace, screen span, frame-clock
  legacy decay, adaptive/Physics drains). Remaining differences are host-only
  data mapping/routing or A/B simulation choices, not WASM engine math; see
  §4. The oracle, `research/engine/{vectors,highres_vectors}.json` and
  `crates/smoothscroll-core/tests/{oracle_vectors,oracle_highres_vectors}.rs`
  pin the result.
* Backup/restore uses text path fields rather than native file dialogs to
  keep the build free of extra COM dependencies; defaults point into
  `<config>/backups/`.
* Interface font subsets only contain glyphs needed by the embedded locales
  and UI code; unusual third-party characters in app/window names fall back to
  the default Latin fonts (CJK names from the 14 locales and common symbols
  render normally).

---

## 10. Research artifacts

* `docs/research/app-spec.md` — extracted v1.41 frontend/backend/UI
  specification, conflicts and decisions (~233 KB).
* `docs/research/engine-v3.md` — Engine V3 formulas, measured traces, open
  questions and how the oracle was built.
* `docs/research/windows-env.md` — WSL→Windows cross toolchain and deployment
  helper notes.
* `research/engine/oracle.js`, `research/engine/vectors.json`,
  `research/engine/highres_vectors.json` — Node oracle wrapper (with
  `SMOOTHSCROLL_HIGHRES=1` kind-byte patch) and 70 + 104 golden vectors;
  `research/engine/gen_highres_vectors.mjs` regenerates the high-res set.
* `.research/` — scratch workspace (toolchain, probes, screenshots, E2E logs);
  git-ignored.
