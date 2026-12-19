# SmoothScroll Engine V3 — reverse-engineered motion spec (INTERIM v0)

Status: **verified** — all 70 normal-input and 104 high-resolution-input golden vectors reproduce row-for-row against the real WASM (see `docs/evidence/oracle-vector-report.md` and `docs/NATIVE_REWRITE.md`). Early-pass sections below marked "open/empirical/approximate" are kept as historical notes; the final ported formulas are documented in the evidence report and §8.5/§8.6.

Sources:
- Real engine: `.research/extracted/assets/smoothscroll_core_bg-DtO-eeSG.wasm` (Rust `crates/core/src/{engine.rs,motion_v3.rs,physics_motion.rs,flick.rs,settings.rs}` per embedded strings; function names stripped).
- Oracle: `research/engine/oracle.js` (ESM; wraps the WASM with the two wbindgen imports). Vectors: `research/engine/vectors.json`.
- Frontend A/B harness in `.research/extracted/assets/Settings-BZsFiqGp.js` (functions `Qn` engine choice, `as` settings tweak, `cs` scenario runner, `Ru` easing preview, `Vu` scenarios).
- Derived constants from `wasm-objdump -d` (helpers in `.research/engine/lead2/{dis.py,cg.py}`; f3 = per-axis update, f5 = wheel input, f60 = input preprocessor).

All numbers below are **integer output units** (the scroll delta the engine emits from `step(dt)` as `[y, x]`; one wheel unit). Sign convention: a wheel event with `delta = -120` produces negative outputs (`y`), positive produces positive. `delta = ±120` is one detent; `step_size_px = 144` means a full-speed detent targets 144 output units.

Confidence tags: **[V]** verified by oracle probing across conditions, **[D]** read from disassembly constants/structure, **[E]** empirical fit / observed table (exact formula still open), **[G]** guess / frontend-derived, unverified in WASM.

---

## 1. Settings accepted by `wasmengine_new(settingsJson)` and `wasmengine_update_settings`

Relevant keys (from `settings.rs`/`engine.rs` string tables and probing; unknown keys are ignored):
`step_size_px`, `speed_multiplier`, `animation_time_ms`, `max_velocity`, `acceleration_max`, `tail_to_head_ratio`, `animation_easing`, `easing_mode`, `easing_mode` values `ExponentialOut|CubicOut|QuinticOut|Linear|Pulse`, `motion_options` object `{precision:'legacy'|'unit'|'twelve', physics:bool, adaptive:bool, flick_momentum:bool, cancel_on_reversal:bool, detent_cadence:bool}`, `reverse_wheel_direction`, `horizontal_smoothness`, `shift_wheel_behavior`, `coast_brake_on_reversal`, `max_speed_px_s`, `high_res_threshold`, `high_res_soft_knee_boost`, `high_res_grab_grace_ms`, `screen_span_scale`, `engine_timing`, `suspend_v3_motion`, `animation_time_enabled`, `wheel_output_mode`, `respect_reduce_motion`.

Defaults observed when the field is omitted (engine side): `step_size_px=144`, `animation_time_ms=220`, `max_velocity=20`, `acceleration_max=10`, `tail_to_head_ratio=5`, `easing_mode='QuinticOut'`, `animation_easing` effectively true, `precision` effectively `legacy` (=> q=12), `speed_multiplier` effectively 1, `reverse_wheel_direction=false`, `cancel_on_reversal=false`, `detent_cadence=false`, `coast_brake_on_reversal=false`, `max_speed_px_s` unlimited, `high_res_soft_knee_boost=0`, `high_res_grab_grace_ms=0`, `screen_span_scale` effectively off. Frontend default profile values agree: `{step_size_px:144, animation_time_ms:220, max_velocity:20, acceleration_max:10}`; default presets live in `Settings-BZsFiqGp.js` `const Ai`.

Field types / clamps (**[V]** unless noted):
- `animation_time_ms`, `step_size_px`, `max_velocity`, `acceleration_max`, `tail_to_head_ratio`, `high_res_*`, `max_speed_px_s` must be JSON **integers** (passing `animation_time_ms:16.667` makes `wasmengine_new` fail with a serde error; oracle throws `new failed ... flag=1`).
- `animation_time_ms` clamped to **[10, 2000] ms**. T=1..10 all behave exactly like T=10 (10 steps at dt=1; last output at t=10); T=2001/3000/10000 behave like T=2000. **[V]**
- `step_size_px` clamped to **[10, 500]**. 0/-10/1 → 10 (delta -120 then totals -10, not 0); 500/501/600/1000 → 500. **[V]**
- `delta` is not clamped at 120; `delta=-10000` gives D=-12000. At `delta=-100000` the engine emits nothing (0 rows, total 0) — threshold somewhere between 65536 and 100000; `-65536` still works (D=78643). Likely an input sanity bound; treat as open (vector pins -65536 vs -100000). **[V]** / open.
- `reverse_wheel_direction=true` negates the output sign for both axes (event `-120` → +144). **[V]**
- `speed_multiplier` had no effect on single/rolling totals in legacy at 0.5/1/2/4 (may only affect particular routes). **[V]** for tested cases.
- `engine_timing`, `animation_time_enabled`, `wheel_output_mode` (`Raw`, `PreserveWholeNotches`, `SmoothPulses`), `respect_reduce_motion` are **ignored by the WASM engine** (backend/app routes inputs; A/B harness sets them but output identical). **[V]**
- `suspend_v3_motion=true` forces the legacy engine route and q=12 quantization even when `physics`/`adaptive`/`Pulse`/`precision:'unit'` are set: physics+suspend = default QuinticOut legacy 12-unit trace, Pulse+suspend = same, unit+suspend = 12-unit trace. **[V]**

### 1.1 Engine mode selection (per axis, from settings)
Mirrors frontend `Qn` and verified in WASM:
1. if `suspend_v3_motion` → **legacy**, q=12.
2. else if `motion_options.adaptive` → **adaptive**.
3. else if `motion_options.physics` → **physics**.
4. else if `animation_easing` && `easing_mode === 'Pulse'` → **pulse** (uses Pulse easing; same legacy sampling/quantization with q).
5. else → **legacy** (easing mode selects curve; `animation_easing:false` forces Linear even if `easing_mode:'QuinticOut'`).
`precision` only selects the output quantum q: `'unit'` → q=1; anything else (`legacy`, `twelve`, absent, under suspend) → q=12. It does **not** change timing/totals for legacy/Pulse; for Physics/Adaptive it changes only quantization (totals identical, e.g. physics single: 22 outputs with unit vs 12 with q=12; physics body same). **[V]**
`flick_momentum`, `detent_cadence`, `cancel_on_reversal` are attached to `motion_options`; `coast_brake_on_reversal`, `max_speed_px_s`, `high_res_*`, `screen_span_scale` are top-level settings.

---

## 2. Easing functions `ease(p)` (p = clamped progress 0..1)

Verified against frontend `Ru` preview and WASM traces:
- `Linear`: `p` **[V]**
- `CubicOut`: `1 - (1-p)^3` **[V]**
- `QuinticOut` (default): `1 - (1-p)^5` **[V]**
- `ExponentialOut`: `1 - exp(-(2 + tail) * p)` where `tail = tail_to_head_ratio` (default 5). Verified tail=3 vs 5 differences match (probe3). **[V]** (WASM confirms exp curve shape; exact (2+tail) coefficient from frontend `Ru` and matching traces)
- `Pulse`: `a(k*p)/a(k)` with `k = clamp(tail_to_head_ratio, 1, 8)` (tail=12,20 behave same as 8; tail<1 behaves as 1), and
  ```
  a(c) = c < 0.001 ? c*c*(0.5 + c*(-1/6 + c*(1/24 - c/120)))
       : c < 1     ? c + expm1(-c)
       :             exp(-1) - (1 - exp(-1)) * expm1(1 - c)
  ```
  WASM constants 0.001, 120, 0.1 match this (a(c) small-c series). **[V]** pulse tail sweep reproduces exactly (tail 5 at 25ms: 20 units; 50ms: 65; 100ms: 120).
- `animation_easing:false` disables easing (trace identical to Linear) regardless of `easing_mode`. **[V]**

---

## 3. Legacy / Pulse engine

### 3.1 Target distance per wheel event
For an input event `(delta, at)` on an axis:
```
rawD = step_size_px * |delta| / 120          # float output units
D    = rawD * accel_factor                   # legacy/Pulse: per-event target before rounding
sign = sign(delta) * (reverse_wheel_direction ? -1 : 1)
```
`accel_factor` is 1 for an isolated event and for the first two events of a burst; for legacy/Pulse bursts it is computed per event from the event-velocity estimate (§4). For a single event D = step_size_px*|delta|/120 exactly (144 for default -120). **[V]** step_size sweep: 60→60, 120→120, 144→144, 240→240, 288→288; delta sweep -30→36, -60→72, -120→144, -240→288, -10000→12000. Physics instead rounds rawD to an integer target first (`D_phys = round(rawD)`; §8), so legacy/Pulse and Physics totals differ slightly for non-multiples of 120 (e.g. delta -24: legacy unit total 29 = round-half-down(28.8); physics 29 = round(28.8); delta -12: legacy 14, physics 14; delta -15: legacy 18, physics 18; delta -18: legacy 22, physics 22; delta -36: legacy 43, physics 43; all equal for the tested values). **[V]**

### 3.2 Sampling / timing
- `T = clamp(animation_time_ms, 10, 2000)` ms. **[V]**
- Each `step(dt_ms)` advances the axis clock by `dt` ms (dt in **milliseconds**; arbitrary dt: 1, 8.333, 50, 100, 250...). No fixed 120 Hz assumption inside the legacy sampler. `p = clamp((clock - event.at) / T, 0, 1)` where `clock` is engine time accumulated by `step(dt)`; an event with timestamp `at` contributes from `at` onward (at=5: first output at 5 ms, settles at 224 ms = 5+219; at=10: first at 10, settles 229). **[V]**
- Sampling is per step, one output per axis per step (`step()` returns `[y,x]`, length always 2). The step where `p >= 1` emits the remaining distance to the final total and clears pending (for acceleration bursts, when the last segment finishes). **[V]**
- T=220 default: last output at 225 ms at 120 Hz (step 27 at 225 ≥ 220); dt=1 exact: last at 220 ms. **[V]**

### 3.3 Quantization / cumulative target and final total
Let `q = 1` (precision unit) or `q = 12` (legacy/twelve). For an isolated segment of target D:
```
cum_target(p) = q * floor(1 + (D - q) * ease(p) / q)       # non-boundary samples
```
and the emitted step delta is `sign * (cum_target - emitted_so_far)`; per-step output clamped to ±480 units. At the end the total emitted magnitude is:
```
total = q * ceil( sum(D_i) / q - 0.5 )      # round-half-down to nearest multiple of q
```
Verified for single events: unit D=14.4→14, 28.8→29, 43.2→43, 57.6→58, 3.6→4, 9.6→10, 144→144; q=12: D=7.2→12, 12→12, 14.4→12, 18→12 (exact half rounds down!), 21.6→24, 24→24, 28.8→24, 36→36, 43.2→48, 57.6→60, 144→144. Also verified on acceleration bursts: unit ΣD=7023.719→7024; q12: ΣD/12=585.31→585→7020; ΣD=3762.029: 313.502→314→3768; ΣD=2245.54: 187.13→187→2244; etc. For q=12, the engine rounds the *sum* (not each event) and can drop/round the remainder (e.g. 7023.7 → 7020). **[V, 9/9 burst cases + single sweep]**
Examples:
- Default {} (QuinticOut, D=144, q=12, T=220, 120 Hz): `8.33:-24, 16.67:-24, 25:-12, 33.33:-24, 41.67:-12, 58.33:-12, 66.67:-12, 91.67:-12, 225:-12` (sum -144). **[V]**
- Linear q=12 T=220 dt=1: `12*floor(1 + 11*t/220)` → chunks at t=1,20,40,...,200,220 (−12 each). **[V]**
- Pulse q=12 tail=5 (same as adaptive single non-unit): `8.33:-12, 25:-12, 33.33:-12, 41.67:-12, 50:-12, 58.33:-24, 66.67:-12, ...` (11 outputs, sum -144). **[V]**
- Pulse q=1 tail=5: 24 outputs at 120 Hz, total -144 ending 225 ms; cumulative matches `floor(1 + 143*e_pulse(p))` (25 ms→20, 50→65, 100→120, 150→137, 200→143, 225→144). **[V]**
- QuinticOut q=1 T=220: `8.33:-26, 16.67:-21, 25:-18, 33.33:-16, 41.67:-12, 50:-11, 58.33:-9, 66.67:-7, 75:-6, 83.33:-4, 91.67:-4, 100:-3, 108.33:-2, 116.67:-1, 125:-1, 133.33:-1, 141.67:-1, 225:-1` (18 outputs, sum -144). **[V]**
- Linear q=1 T=220: `cum(t) = ceil(143*t/220)` for t<220 (t=1:-1, 2:-1, 3:0, 4:-1, ...), t=220→-144. **[V]**

**Exact-integer boundary caveat (important for bit-exact tests)** [E/open]:
When `(D-q)/q * ease(p)` is an exact integer the real engine sometimes stays at `k` and sometimes takes `k+1` (e.g. Linear q=1: T=220 at t=20→cum 13, t=100→65, t=180→118?; T=550 at t=50→14; T=440 at t=40→14; T=660 at t=60→13; T=143 at t=27→27, t=28→29, t=29→29, t=30→31). This comes from the engine integrating in f64 with a per-step remainder/accumulator (f3: `floor((dt_ms*0.001*rate + state[608])/12)` for q=12, and `floor((dt*0.001*rate + state[456])/q)` with q chosen by `1|12` at f3 ~4081-4094/4373-4390), not closed-form `elapsed/T`. All non-boundary samples follow the closed form exactly. At 120 Hz the main boundary cases are Linear T=220 at t=100 ms (cum 65) and Linear T=550 at t=50 ms (cum 14); both are pinned in `vectors.json`. **Recommendation: implement the closed form; if exact parity is required use the vectors and expect ±1 only at exact boundaries.**

### 3.4 Multiple events on one axis (layering)
Every accepted wheel event creates its **own independent target segment** over `T` ms; segments are additive on the axis. Opposite-direction events however cancel remaining travel of the current segment and start a new segment from the current position (§7). Same-direction events do not cancel: totals add (N events → ≈144*N without acceleration; e.g. same-dir -120 at 0 and 150 with coast enabled → total -288, outputs show -6s then a jump to -10/-11 at 150 as the second segment starts while the first is ending). With acceleration the per-event D is scaled (§4). **[V]**

---

## 4. Acceleration (legacy/Pulse) and detent cadence

### 4.1 Legacy/Pulse burst model — VERIFIED [V]
Per axis, for each wheel event i (same direction; opposite sign is handled as reversal §7):
```
# events 1 and 2 of a burst: v = 0  (no acceleration)
# for i >= 3:
dat  = at_i - at_{i-1}                    # event timestamp gap (ms)
dclk = clock_i - clock_{i-1}              # engine-clock gap at which the two events are processed (step times, ms)
Delta = max(dat, dclk)
v_i  = min(max_velocity, 0.3 * (1000 / dat) + 0.7 * v_{i-1} * exp(-0.693 * Delta / 200))
accel_factor_i = 1 + (clamp(acceleration_max, 1, 20) - 1) * min(v_i / max_velocity, 1)^2
D_i = step_size_px * |delta_i| / 120 * accel_factor_i
```
- `v` is the velocity estimate (EWMA of event rate); it is stored at per-axis state `+168` (verified via memory dumps: gap 50 ms → 0, 0, 6, 9.531895, 11.61094, 12.83477, 13.55518, 13.97924; gap 20 → 0,0,15,20,20...; gap 100 → 0,0,3,4.485034,5.22014,5.58403; capped at `max_velocity`). Constants 0.3, 0.7, 0.693, 200, 300 ms; `dat` uses event `at` timestamps, `dclk` uses the engine clock when each event is processed, and the decay uses `max(dat, dclk)`.
- **Exact implementation (verified by accel agent via f59/f3 + state dumps)**: per-axis `+144`=last event timestamp ms, `+168`=v, `+176`=clock ms since last event (0 at event, `+dt` each f3 step), `+136`=streak flag, `+152`=accumulated impulse (0 on wheel path), `+248`=target-position accumulator, `+256/-264`=cumulative target. Between events f3 decays `v` **each step**: `v *= exp(-0.693*dt_ms/200)`, clamp `<0.1 → 0`, and `+176 += dt`. On the next event f59 does: `elapsed = at_i - at_{i-1}`; `decay_ms = max(elapsed - clock_since_last_event, 0)`; `v *= exp(-0.693*decay_ms/200)`; then `v = clamp(0.3*(1000/elapsed) + 0.7*v, 0, max_velocity)`; `<0.1 → 0`. Net decay = `exp(-0.693*max(at_gap, clock_gap)/200)` — exactly the `max(dat,dclk)` rule above, but implementable directly with the per-step decay + residual `decay_ms`. First two events of a burst have v=0 (f59 not applied / streak not established). **[V]**
- `accel_factor_i = 1 + (am-1)*(v_i/mv)^2` verified: at event 3, gap 50 (v=6): factor 1.81 → D3=260.64; gap 20 (v=15): factor 6.0625 → D3=873; cumulative targets in state match (548.64, 1161.0) and final totals match. **[V]**
- Final total = `q * ceil(ΣD_i / q - 0.5)`; verified 9/9 burst cases for both q=1 and q=12 with constants 0.3/0.7/0.693/200 and `Delta=max(at gap, clock gap)` (see §3.3). **[V]**
- No acceleration for N=1,2. Acceleration begins at event 3 (event 2 sees v=0 in legacy/Pulse). **[V]**
- scaling: totals grow quadratically in `v` and are capped at `accel_factor = acceleration_max` (e.g. 20 ms gap saturates: events 4+ each add 1440 = 10*144 at defaults; N3 total -1161). `acceleration_max=1` → no accel. `speed_multiplier` has no effect (state identical for 0.5/1/2/4). **[V]**
- rolling totals measured (legacy unit; q12 slightly different due to final rounding): 12 events: gap16.67→-14401, 20→-14121, 25→-13820, 33.3→-12824, 50→-7024 (q12 -7020), 75→-3703 (q12 -3708), 100→-2685, 150→-2062, 200→-1884, 300→-1784; N sweep at 50 ms: N1 -144, N2 -288, N3 -549, N4 -987, N5 -1568, N6 -2246, N8 -3762, N12 -7024. Full tables in `.research/engine/lead2/legacy/p19.mjs` / `p20.mjs`. **[V]**

### 4.2 `detent_cadence` [V empirical, mechanism open]
Legacy/Pulse with `motion_options.detent_cadence:true` uses the **Physics-style acceleration target model** (same D_i/totals as Physics rolling) while still playing each segment with the legacy/Pulse easing profile:
- rolling totals with cadence: 50 ms: N3 -1108 (=Physics), N4 -2099 (=Physics), N6 -4588, N12 **-13069** (=Physics); 20 ms: N3 -509, N4 -870, N6 -2070 (=Physics N3/N4); 100 ms: N4 -930 (=Physics). **[V]**
- rows differ from non-cadence: at 50 ms event2/3 emit larger chunks sooner (e.g. 50ms:-16, 58ms:-16 ... vs -10,-11 for cadence=false; at 100ms:-42 vs -21). `v` (state+168) and cumulative target (state+256) are identical to cadence=false; the difference is in the emission/accel integration path (state +584/+432 etc. used only in cadence branch). Exact step equation unresolved; totals and vectors pin it. **[V]/open**
- Physics/Adaptive: `detent_cadence` flag had no effect in tested cases (they already use event timing/budget path). **[V]**
- `speed_multiplier` has no effect in any tested legacy/rolling case. **[V]**

## 5. Precision modes — summary
- `precision:'unit'` → q=1. `precision:'legacy'`, `'twelve'`, missing → q=12. `legacy` and `twelve` produce **identical** traces in all tested scenarios (single, rolling, reversal, physics, adaptive). The distinction is frontend routing (legacy = old route, twelve = explicitly opt into V3 output), not engine math. **[V]**
- Physics/Adaptive outputs are affected only by quantization: physics single defaults `{physics:true}` → 12 outputs of -12 (ends 191.67), with `precision:'unit'` → 22 outputs (ends 191.67); totals identical (-144). Adaptive single defaults → 11 outputs (Pulse-shaped q=12), unit → 24 outputs. **[V]**
- Quantized outputs are always multiples of q; non-multiple of q inputs round through the cumulative formula (e.g. delta=-10, step=144, unit → D=12 total -12; delta=-1 → D=1.2 → total -1, single output at 8.33ms). For q=12 and D<12 test pending; total likely `floor`-ish.

---

## 6. Horizontal axis
- `on_hwheel(delta, at)` feeds axis x; `on_wheel` feeds axis y. Both use the same per-axis engine state (axis0 = y at state+0, axis1 = x at state+632) and produce `step()` → `[y, x]`. **[V]**
- Axes are independent: simultaneous `on_wheel(-120)` + `on_hwheel(-120)` produce `[−6,−6]` at 8.33ms etc. and totals `[-144,-144]`; a horizontal event at 0 and vertical at 100ms overlap, horizontal continues to 225, vertical continues to 317; rows report both. **[V]**
- `horizontal_smoothness` is a routing/backend setting (not needed for WASM `on_hwheel`; WASM smooths hwheel directly). `shift_wheel_behavior`/`vertical_to_horizontal` are backend/frontend routing; the WASM event carries only delta + at + axis. **[V]/[G]**
- `reverse_wheel_direction` flips sign on both axes (tested vertical; assumed shared). **[V]**

---

## 7. Reversal / cancel / coast brake

### 7.1 Legacy / Pulse reversal (no flags)
When an event with **opposite sign** arrives while the current segment is still pending:
- the remaining travel of the current segment is **cancelled** (it does not finish), and
- a **new independent segment** with target D (of the new event, acceleration rules applied) starts at the current time and runs for T ms from the current position.
Measured (Linear unit, T=220, single -120 then +120 at gap g):
- g=50: -28 emitted before 50; then +144 over 50..267; total +116, last 267.
- g=100: -60 before; +144 → total +84, last 317.
- g=150: -96 before; +144 → total +48, last 367.
- g=200: old emitted -132 before 200; then +144 → total +12? (measured gap200 total=19; the exact pre-200 emitted sum depends on the 120Hz steps/rounding; e.g. -125+144=19). last = 417.
- g=250 (old finished at 225): both segments complete → total 0, last 467.
**[V]** (cancellation is exact-travel cancellation; the new segment's target is not reduced by prior travel).
`cancel_on_reversal:true` produces **identical** traces to default in legacy/Pulse for all gaps tested → ignored by legacy/Pulse. **[V]** (It is a Physics/Adaptive feature; lead: always on there.)

### 7.2 `coast_brake_on_reversal` (legacy verified; Physics pending)
Legacy behaviour (Linear unit; single -120 at 0, reverse +120 at gap g; T=220):
- If the reverse event arrives while the old segment is pending AND the **event-timestamp gap since the previous wheel event is ≥ 160 ms** (g=159 normal, g=160 brakes; gap is computed from the events' `at` timestamps, not delivery steps — g=159 and g=160 are delivered on the same 120Hz step yet behave differently): the reverse event is **dropped**, the remaining old travel is cancelled, and the axis stops at the last emitted value. Pending becomes false. total = emitted before the event (g=160/161/165/166 → -103, last 158.33; g=170 → -109; g=180 → -114; g=190 → -120; g=200 → -125; g=208 → -131; g=220 → -141). **[V]**
- A later event (same or opposite direction) after the brake starts a fresh segment normally: events -120@0, +120@200 (braked), +120@300 → +144 segment from 300 to 517; total 19 (= -125+144). -120@0,+120@200,+120@300 → total -269 (= -125-144). **[V]**
- g≥225 (old segment already settled before reverse) → normal reversal, total 0; e.g. g=230 → -144 then +144, last 450. **[V]**
- g≤159 → normal reversal (§7.1): g=150 total 51; g=159 total 41 (old -103 + 144). **[V]**
- Same-direction events are never braked (g=150/200/250 with coast: normal additive/accelerated motion). **[V]**
- No `coast_brake_on_reversal` effect for single events. **[V]**
- Threshold ≈ `>=160 ms` measured at T=220; whether it scales with T or is a fixed 160 ms constant is open (T sweep pending). The 0.045 s (45 ms) constant appears in f3 near the cancellation math (f3 ~4207–4219: `dt * -0.001 / 0.045 * round(...)`), likely a cancel/ramp window for the brake or reversal blending. **[D]/open**
- For Physics/Adaptive see §PENDING.

---

## 8. Physics / Adaptive / Flick / High-res / Max speed / Screen span / Cadence

State map (from memory dumps + phys teammate's wasm2c/trace work; full detail in `.research/engine/lead2/phys-notes.md`): per-axis struct 632 bytes (axis0 at self+0, axis1 at self+632; self=eng_ptr+8), shared ctx at self+1264. Axis fields: `+48` float remaining target, `+144`/`+168` accel/velocity estimate, `+176`/`+448` time, `+200` phase-A duration t0, `+208` v0/decay λ, `+216` H, `+224` pos, `+232` v_end, `+240` active flag, `+248` residual `-(pos+D)`, `+256/-264` signed/abs target, `+288/+296` emitted magnitude/count, `+440` average step velocity, `+456` quantizer accumulator, `+464` sign, `+470` mode, `+584` smoothed velocity, `+608` q12 accumulator, `+628` pending counter. Shared ctx: `+0` cap enabled, `+8` max_speed_px_s, `+16` max_velocity, `+48` soft-knee boost, `+56` screen-span factor (always 1.0 in our probes), `+64` precise_multiplier(0.35), `+72` quick_multiplier(2.5), `+80` speed factor (1.0), `+88` step_size, `+92` T, `+96` accel_max, `+100` tail, `+104` grab grace, `+112` cancel_on_reversal, `+113` detent_cadence, `+114` physics, `+115` adaptive, `+116` flick_momentum, `+117` precision unit, `+118` animation_easing, `+119` reverse, `+133` screen_span_scale, `+136` easing enum.

### 8.1 Physics single detent — VERIFIED MODEL [V]
Let `rawD = step_size_px * |delta| / 120`, target `D = round(rawD)` (integer; -1→1, -2→2, -3→4, -8→10, -10→12, -12→14, -24→29, -60→72, -120→144, -240→288), `L = D - 1`, `T = animation_time_ms / 1000` s (clamp 10..2000 ms). Initial state (after wheel event, before first step): `pos = -L`, `v0 = 2*L/T` px/s, `t0 = min(0.04, 0.275*T)`, `λ = min(3/T, 1350/(animation_time_ms - 80))` s^-1 (= `1 / max(T/3, (T_ms-80)/1350)`), `H = clamp(0.1*T, 0.008, 0.02)` (stored; role in step not fully confirmed), `v_end = v0`.
Per step (`dt` ms; `dt_s = dt/1000`):
1. Advance velocity profile `v = field +232`:
   - Phase A while `elapsed <= t0`: `v_end = v0`, `v_avg = v0`.
   - Phase B/C after t0: exponential decay `dv/dt = -λ v` while `λ v > a`; then constant deceleration `dv/dt = -a` with `a = 0.65 * v0 * λ`; so `v* = a/λ = 0.65*v0`. For a pure exponential step: `v_new = v_old * exp(-λ dt_s)`; pure linear: `v_new = v_old - a*dt_s`; `v_avg` over the step is the exact average (exp: `(v_old - v_new)/(λ dt_s)`; linear: `(v_old+v_new)/2`; transition step blends at `v*`; exact blend formula open — see §12).
   - `pos += v_avg * dt_s` (pos in px = output units; starts -L, moves toward 0).
   - Final snap: when `remaining = |pos|` < next step's planned displacement, set `v_new = 0`, `pos = 0`; total emitted magnitude `D`.
2. Output: cumulative magnitude after the step = `floor(pos + D)` (pos starts at -(D-1), so initially `floor(1)`=1 → no output is emitted for that offset); step output = sign * (cumulative - previously emitted). Equivalently this is the unified law `cum = floor(1 + L * e(t))` with eased progress `e(t) = 1 - (pos + L)/L` — physics is a different progress/easing profile over the same target formula as legacy. **[V: trace matches state pos exactly]**
Trace default (delta -120, unit): `8.33:-11, 16.67:-11, 25:-11, 33.33:-11, 41.67:-11, 50:-10, 58.33:-9, 66.67:-9, 75:-8, 83.33:-8, 91.67:-6, 100:-7, 108.33:-5, 116.67:-6, 125:-4, 133.33:-4, 141.67:-4, 150:-2, 158.33:-3, 166.67:-2, 175:-1, 191.67:-1` (22 outputs, total -144, last 191.67 ms); q12: twelve -12 outputs, same target profile, last 191.67. **[V]**
- Max velocity/acceleration_max/soft-knee/grace: no effect on single detent. `animation_time_ms` and `step_size_px` only. T sweep (delta -120): T=10→last 33 ms rows -60,-52,-27,-5; T=50→42 ms rows -48,-46,-32,-15,-3; T=100→83 ms rows -24,-24,-24,-22,-18,-14,-10,-5,-2,-1; T=220→192; T=440→425 ms rows -6,-5,-6,-5,-6,-5...; T=1000→1017 ms rows -3,-2,-3,-2,-2,-3...; T=2000 identical to T=1000 (physics T appears clamped to 1000 for single; open). **[V]**
- q=12 quantization of physics: `cum_out = 12 * floor?` emitted chunks; total = `12*ceil(D/12 - 0.5)`? observed D=14→12, 18→12, 24→24, 29→24, 144→144; equals unified `q*ceil(sumD/q - 0.5)` with sumD=D. **[V]**

### 8.2 Physics multi-event / rolling — VERIFIED TARGET MODEL + measured tables [V model, b recurrence open]
State/retarget (verified via memory dumps, phys-notes R1): the axis keeps cumulative signed target `target` (+256), position `pos` (+224, remaining negative), and output offset `out_off`. On each event: `target += D_new`, `pos -= D_new` (already emitted = `floor(pos + target + out_off)` unchanged). Emitted cumulative = `floor(pos + target + out_off)` (sign of delta); final total = `target` (rounded/quantized by q as `q*ceil(ΣD_i/q - 0.5)`).
Per-event target:
```
D_i = (|delta_i|/120) * clamp(step_size_px,10,500) * accel_factor_i
b_i = rolling velocity estimate (f59, axis state +136..191; px/s-like, capped at mv)
x_i = clamp((b_i - min(0.2*mv, 4)) / (mv - min(0.2*mv, 4)), 0, 1)      # mv = clamp(max_velocity, 5, 50)
accel_factor_i = 1 + x_i^2 * (clamp(acceleration_max, 1, 20) - 1)
```
- Verified from f5 wasm2c + sweeps: with mv=20 the offset is `min(0.2*mv,4)=4`, denominator `mv-4=16`. First event of an isolated motion has `b_1=0` → factor 1 → D_1 = raw D = 144 at defaults. **[V]**
- `b_i` recurrence (f59): `b_new = clamp(0.3*(1000/gap) + 0.7*b_old*decay, 0, mv)` with `decay = exp(-0.693*(gap-Δ)/200)`; exact `gap`/`Δ` bookkeeping and the cascade giving the observed `b` sequence are still being finalized (see phys-notes R1/R5). Observed effective `b` from D_i at defaults, 12×-120@50: `b = 0, 9.295, 14.270, 16.933, 18.358, 19.121, 19.530, 19.748, 19.865, 19.919, 19.961, 19.979`; for 4 events 0,60,100,120: D_i = 144, 260.3433, 572.7836, 724.3218. **[V values; recurrence open]**
- 2-event gap sweep (delta -120, defaults) cumulative target magnitude: gap 17→288, 20→289, 25→297, 30→314, 40→364, 50→429.9252, 60→404.34, 75→374, 100→337.7539, 125→315, 150→301.6876, 175→294, 200→289.7597, 220+→288. (Non-monotonic in gap: strongest around 50 ms; reset at ≥250 ms.) Effective b_eff (phys-notes): 20:.56, 25:1.67, 30:2.83, 40:4.84, 50:6.62, 60:5.98, 75:5.15, 100:3.93, 125:2.89, 150:2.08, 175:1.36, 200:.79, 250:0 — note this table used another formula; prefer D_i/b values above. **[V]**
- 3-event totals: 20→-509, 50→-1108, 100→-618, 150→-478, 200→-439, 250+→-432. 4-event: 20→-870, 50→-2099, 100→-930. 12×-120@50→**-13069** (cumulative targets: 144, 429.9252, 1107.8718, 2098.6251, 3286.3141, 4587.8676, 5952.7901, 7352.3254, 8770.5863, 10198.9274, 11632.6803, 13069.3346; 83 outputs, last 691.67 ms). **[V]**
- Physics T effect: single-detent profile scales with T (see §8.1); multi-event trajectory/rolling uses impulse/budget dynamics and T independence for totals; T for multi-event partially open. **[V total]**
- **Exact `b_i` recurrence / step integration**: open; use measured tables + golden vectors (`physics_rolling_12x50_unit`, `physics_single_*`, `adaptive_*`, `physics_flick_*`). `.research/engine/lead2/phys-notes.md` holds the full state-field map and R1–R5 refinements.

### 8.3 Adaptive — VERIFIED RULE + open handoff detail [V]
- Single isolated detent: **byte-identical to Pulse** for all deltas tested (-12,-30,-60,-90,-120,-180,-240,-360,-480, unit and q12); total = Pulse target, last 225 ms. **[V]**
- Target distances are always Physics': with ≥2 events total always equals the Physics total for the same events (2-event gaps 17..400, 3-event 20..150, flick patterns, mixed deltas): e.g. 2@50 -430, 2@100 -338, 3@20 -509, 3@50 -1108, 12@50 -13069; edge 3×@200: adaptive -438 vs physics -439 (1-unit). **[V]**
- Trajectory: starts in Pulse; when a subsequent event arrives with enough velocity, the remaining travel is executed with Physics dynamics (plateau/decay). For delta -120, the 2-event switch threshold is a gap in **(100, 110] ms**: gap 100 → physics-like plateau (-17×5); gap 110 → pulse-like bell (-7,-11,-16,-19,-22). Velocity/energy dependent: gap 150 with delta -240 is physics-like; gap 200 with delta -240 is pulse-like; flick bursts force physics after row 5. After promotion rows can match Physics (4×@20 identical). Totals always Physics'. **[V]/[E]**
- In-flight Pulse→Physics handoff: previous emitted stays; remaining target + new target handled by physics so final total = Physics. Exact state transfer formula open. Adaptive+flick total = physics+flick. **[V total]**

### 8.4 Flick momentum — EMPIRICAL [V]
Only `motion_options.flick_momentum:true` (top-level ignored). Works in Physics and Adaptive; result is extra target distance (`out_off`/`pos` extension at the late trigger; `target` (+256/+264) unchanged). Probed (delta -120, step 144, defaults unless noted):
- Base vs flick (physics): 0,60,100,120: -1701 → **-2061** (extra 360), last 341.7→441.7 ms; 0,40,70,90: -1407 → -1758 (extra 351). Extra 360: 0,50,90,110 / 0,70,110,130 / 0,80,120,140 / 0,50,80,100 / 0,60,90,110 / 0,55,95,115 / 0,65,105,125 / 0,60,100,120,130 / 0,40,70,90,100. Adaptive: 0,60,100,120 -1701→-2061.
- No trigger (extra 0): 0,60,100 (3 events); 0,60,100,120,140; 0,60,100,120,150; 0,60,100,120,180; 0,60,100,140; 0,100,150,180; 0,30,60,90; 0,20,40,60; 0,50,100,150. Trigger eligibility near 0,60,100,x: x=120/125/130 ok, x=131/140 fail (so 4th event within ~130 ms of first); 5th event: at 130/135/136 ok, 140 fail.
- Extra magnitude: approx `min(0.25 * D_cum, 360)` (+0.5) for defaults: 360 at step≥~125; step 72→212.3, 90→265.6, 100→295.4, 110→325.3, 120→354.1, 125→360; max_velocity 30→315.4, 40→250.6; acceleration_max 2→175.0, 5→268.8, 10/20→360. T-dependence for 0,60,100,120: T≤116→0, 118→41, 120→97, 122→149, 124→199, 126→246, 128→290, 130→332, ≥132→360. Delta -60/-180 never trigger (delta -120 does; only delta -120 in -30..-240 sweep). **[E]**
- Exact trigger predicate/extra formula: open (`crates/core/src/flick.rs`); use phys-notes R3 + vectors `physics_flick_off/on_0_60_100_120`, `physics_flick_on_nonflick_0_60_100`, `adaptive_flick_on_0_60_100_120`.

### 8.5 High-resolution input path (kind=1) — VERIFIED [V; corrected]
**Correction:** the earlier "inert" observation was a wrapper artifact, not missing WASM behavior. The shipped `on_wheel`/`on_hwheel` wrapper hardcodes the 24-byte input struct's kind byte (`arg1+9`) to 0. Setting `SMOOTHSCROLL_HIGHRES=1` in `research/engine/oracle.js` patches that instruction byte to 1 in both wrappers (`wasmengine_on_wheel`, `wasmengine_on_hwheel`); the real high-res path then runs. 104 kind=1 vectors (`research/engine/highres_vectors.json`) now match row-for-row; `high_res_threshold` remains genuinely ignored (no WASM ctx/state field).
- **Soft knee:** high-res-only velocity estimator in axis state, updated per high-res event from the previous high-res event in the same direction: `elapsed > 499 ms` or sign mismatch → 0; `0 < elapsed <= 499` → `v = 0.3*(|delta|/120*step)/elapsed_s + 0.7*v_old*exp(-0.693*elapsed_ms/200)` (the decay uses milliseconds/200); first or non-high-res event → 0. Distance factor `1 + min(boost,4)*v/(v+800)`.
- **Flick / Adaptive:** HighResWheel events never arm or apply flick; Adaptive + HighResWheel skips the Pulse phase and starts directly in Physics (rows equal Physics).
- **Stop grace:** axis timer accumulates `dt` only while pending and resets to 0 on every event; triggers when `timer > grace_ms` **and** pending > 300 strictly. Legacy/cadence clears the ring and starts a fresh `ExponentialOut` T=100ms/tail=5 segment of 300 units with `rem=300`; physics/adaptive starts a fresh `PhysState` with target=300, `pos=-300`, `v0=|ph.v|` clamped 300..28800, `t0=min(0.55*300/V, 0.075)`, `H=clamp((clamp(600/v0,0.04,1))/10, 0.008, 0.02)`. Events during an active drain retarget the drain state normally.
- **Screen span:** ctx+56 factor `clamp(factor, 0.85, 1.35)` multiplies target distance after the soft-knee factor (the host supplies `monitor_height_px/1080`; the span factor is not hardcoded to 1.0 in WASM).
- **Other high-res fixes:** legacy acceleration velocity decays on the frame clock (`exp(-0.693*dt/200)` each step; event gap only drives the rate term), and Physics baseline is `pos = -(D - q)` (q=1 → -(D-1), q=12 → -(D-12)) with unified emission `q*floor((pos+D)/q)`. High-res pending target travel above 14400 units (Physics/Adaptive) or 115200 (legacy/cadence) resets the axis and drops the triggering event.

### 8.6 `max_speed_px_s` cap — VERIFIED MECHANISM [V]
The WASM treats `max_speed_px_s` as a cap on output **units per second** (1 unit/ms = 1000 units/s) in Physics/Adaptive; `max_speed_px_s:0`/absent = unlimited. Evidence: single -120 with cap 1000: first rows `-8,-8,-9?` (~8.33/frame = 1000/s), total still -144, last 191.67; cap 2000/4000/8000 identical to unlimited (natural peak 11/frame = 1320/s). Rolling 12×-120@50: cap 4000 → same total -13069, last 3491.67 ms; cap 8000 → last 1925 ms; unlimited → last 691.67 ms; cap 1000 does not finish in 8 s (emits at ~1000/s, pending true). Cap limits peak rate and lengthens the tail without changing total distance. Exact per-step cap formula (rate clamp inside physics integration / target advance) open; use vectors (`physics_single_cap1000_unit`, `physics_rolling_12x50_cap4000_unit`) and phys-notes §6. **[V]**

### 8.7 Reversal/coast in Physics & Adaptive [V]
- Opposite-direction event while pending: remaining old travel is cancelled and the new D segment starts from current position (same as legacy); `cancel_on_reversal` toggles nothing (physics always cancels; legacy always cancels too). Physics reverse gap 100 → total 39 (old emitted -105 +144?), gap 160 → total 4; sweep vectors included. **[V]**
- `coast_brake_on_reversal:true` (top-level): reverse arriving while pending with event-timestamp gap since previous event **≥160 ms** cancels remaining old travel and **ignores** the reverse event; gap 159 normal (total 4), gap 160/161/165 brake (total -140, last 158.33), gap 170 -142 (last 166.67); gap 199 → -144?; gap 260 old settled (last 191.67) → normal total 0. Threshold identical to legacy (160 ms) across modes at T=220. **[V]** (T-dependence of 160 ms open.)
- `coast_brake_on_reversal` inside `motion_options` is ignored; must be top-level. `cancel_on_reversal` inside `motion_options` parsed but effect-free in WASM. **[V]**

## 9. Reset / update_settings / event timestamps
- `at` is the event timestamp in ms (f64→u64 truncated by the wrapper). Engine clock advances by `step(dt)`; events are processed on the first step whose clock ≥ `at`; segment progress is measured from `at` to clock (`p=(clock-at)/T`). Legacy single with at=5 dt=1: first output at 5 ms, settles 224; at=10 → first 10, settles 229. **[V]**
- `reset()`: clears pending state and emits nothing; the next wheel event works normally. **[V, phys R5]**
- `update_settings(json)` mid-flight: with identical settings the motion continues; changing a physics field (e.g. precision/step/T) makes `pending` become false and the remaining motion is **silently dropped** (no remaining output emitted). Exact dependency set of "physics field" vs legacy not exhaustively mapped. **[V, phys R5]**
- Axes independent: vertical + horizontal at the same step → `[y,x]` = totals (-144,-72) and both progress; horizontal alone gives x=-144. **[V]**

## 10. Oracle API and exact vectors

Oracle: `research/engine/oracle.js` (ESM; `research/engine/package.json` has `"type":"module"`):
```js
import { Engine, run, DT120 } from './research/engine/oracle.js';
const e = await Engine.create(settings);   // settings = object passed to wasmengine_new
e.wheel(-120, 0); e.hwheel(-120, 0);       // delta (int), at (ms timestamp, f64)
const [y, x] = e.step(1000/120);           // dt in milliseconds; returns [y, x]
e.pending; e.reset(); e.updateSettings(newSettings); e.free();
const r = await run(settings, [{at:0, delta:-120}], {dt: DT120, maxMs: 5000});
// r = {rows:[{i,ms,y,x}], steps:[[y,x]...], total:[y,x], firstMs, lastMs, pending}
```
CLI: `node research/engine/oracle.js --demo`, or `node research/engine/oracle.js '{"easing_mode":"Linear"}' '[{"at":0,"delta":-120}]' [dtMs] [maxMs]`, add `--json` for the full step trace. `SMOOTHSCROLL_WASM` overrides the WASM path.

Vectors: `research/engine/vectors.json` — **70 normal-input golden vectors**, each `{id, settings, events:[{at,delta,axis?}], dt, maxMs, expected:{steps:[[y,x]...], total:[y,x], firstMs, lastMs, rows, pending}}`, generated from the real WASM. Coverage: legacy easing curves (default/Quintic/Cubic/Expo tail3/5/Linear), Pulse (tail 2/5/12-clamp, unit/q12), precision legacy/twelve/unit, time clamps (T=1→10, T=3000→2000), step clamps (0→10, 1000→500), delta scaling (-1,-30,-240,-12000 per-step clamp), boundary cases (Linear unit T=220 at 120 Hz, T=550 at 120 Hz, dt=1), rolling acceleration (12×50 unit/q12/cadence, 4×20, 3×50, accel5/mv10), Physics single (unit/q12/cap1000/minus60), Physics rolling (12×50, cap4000), flick (off/on/nonflick, physics+adaptive), Adaptive single/rolling/3×50/2×50/minus60/flick, legacy reversal, cancel-ignored, coast brake (legacy/phys, 159/160/230/260, brake-then-new), precision twelve vs legacy, reverse_wheel_direction, suspend_v3, ignored compat flags, horizontal single/simultaneous/then-vertical/reverse. (The earlier "high-res inert"/"screen-span inert" entries here were wrapper artifacts; high-res is covered by the separate set below.)

High-resolution vectors: `research/engine/highres_vectors.json` — **104 kind=1 golden vectors**, generated from the patched WASM (`SMOOTHSCROLL_HIGHRES=1 node research/engine/gen_highres_vectors.mjs`; `oracle.js` flips the wrapper's `arg1+9` kind byte from 0 to 1 in `on_wheel`/`on_hwheel`). Coverage: soft-knee boost 0/2/4 and slow-gap 499/500 boundaries, reversals, quad deltas, high-res flick-disabled and Adaptive-forced-Physics, stop grace for legacy/cadence/physics/adaptive (three20/roll7x20/roll12x50, 10/30/60/100/200/1000 ms windows, pending >300 strict edge d250/d251, single 360/600, events during drains and repeated triggers), legacy/cadence/physics with default vs Twelve vs Fine precision, q=12 Physics baselines, screen-span 500/1200/2160 heights, horizontal axes, `max_speed_px_s` caps for every mode, and the 14400/115200 pending-distance overflow reset. Both sets are replayed by `tests/oracle_vectors.rs` and `tests/oracle_highres_vectors.rs` and currently match totals and rows 174/174. To test a Rust core: for each vector feed `settings`, then per step `i` deliver events with `at <= i*dt`, call `step(dt)`, compare `[y,x]` against `expected.steps[i-1]`; also compare `total`, `firstMs`, `lastMs`.

Reproduce/regenerate: `node .research/engine/lead2/gen_vectors.mjs`.

## 11. Implementation notes (portable pseudocode)

```js
// ---- state ----
// per axis: segments[] (legacy/Pulse), clock_ms, emitted_units, accel history
//            physics: pos, v_end, v0, t0, lambda, elapsed, target D, active
// shared: settings/clamps, frame clock (advanced by step(dt)), last event at/clock, coast state

// ---- constants ----
// T = clamp(animation_time_ms, 10, 2000); step = clamp(step_size_px, 10, 500)
// max_velocity default 20; acceleration_max clamped [1,20] (legacy factor uses (am-1); saturates at am)
// tail default 5; q = (motion_options.precision === 'unit') ? 1 : 12
// coast-brake pause threshold = 160 ms; per-step output clamp = ±480; max_speed_px_s in units/s (0/absent = off)

// ---- mode selection ----
// suspend_v3_motion -> legacy q12; else adaptive -> adaptive; else physics -> physics;
// else (animation_easing && easing_mode==='Pulse') -> pulse; else legacy (easing_mode, animation_easing=false -> Linear)
// NOTE: physics/adaptive/flick_momentum/precision/cancel_on_reversal/detent_cadence only read from motion_options;
//       coast_brake_on_reversal, max_speed_px_s, high_res_*, screen_span_scale, step/T/mv/am/tail/easing top-level.

// ---- legacy / pulse ----
// on event: rawD = step * |delta| / 120; D = rawD * accel_factor (per §4); sign = ...
//   opposite-sign while pending: if (coast && pending && at - lastEventAt >= 160) { drop event; pending=false; /* old stops */ }
//   else { cancel remaining of current segment; push new segment(seed D, T, easing, at); }
// per step: clock += dt; for each active segment p=clamp((clock-at)/T,0,1);
//   cumTarget = q * floor(1 + (D - q) * ease(p) / q);  // exact boundaries: floor(1+...) gives k+1 at exact integers;
//       real engine sometimes yields k (see §3.3); at p>=1 segment contributes final D.
//   out = sign * (cumTarget - emitted) clamped ±480; total final = q*ceil(sumD/q - 0.5)
//   ease: Linear p; Cubic 1-(1-p)^3; Quintic 1-(1-p)^5; Expo 1-exp(-(2+tail)*p); Pulse a(kp)/a(k)
//     a(c)= c<0.001 ? c*c*(.5+c*(-1/6+c*(1/24-c/120))) : c<1 ? c+expm1(-c) : exp(-1)-(1-exp(-1))*expm1(1-c); k=clamp(tail,1,8)

// ---- legacy acceleration (non-cadence) ----
// per axis keep vOff, lastAt, lastClock; on same-sign event i:
//   if i<=2: v=0; else { dat=at-lastAt; dclk=clock-lastClock; Delta=max(dat,dclk);
//     v = min(mv, 0.3*(1000/dat) + 0.7*vOff*exp(-0.693*Delta/200)); }
//   factor = 1 + (clamp(am,1,20)-1) * min(v/mv,1)^2; D = rawD * factor; vOff=v
// detent_cadence=true: use physics-style acceleration targets (same D_i/totals as physics) with legacy/Pulse easing rows
//   (exact cadence step path open; see §4.2; totals match Physics)

// ---- physics single ----
// D = round(step*|delta|/120); L=D-1; T=animation_ms/1000; v0=2*L/T; t0=min(0.04,0.275*T)
// lambda=min(3/T,1350/(animation_ms-80)); H=clamp(0.1*T,0.008,0.02); a=0.65*v0*lambda; pos=-L; v=v0; elapsed=0
// per step: dt_s=dt/1000; elapsed+=dt; if elapsed<=t0: vAvg=v0, vNew=v0;
//   else { if lambda*v > a: vExp=v*exp(-lambda*dt_s); if lambda*vExp >= a { vNew=vExp; vAvg=(v-vNew)/(lambda*dt_s);} else {/* transition: exact blend open */} }
//   else { vNew=max(0,v-a*dt_s); vAvg=(v+vNew)/2; }
//   pos += vAvg*dt_s; if remaining <= planned: pos=0; v=0; vNew=0;  cum=floor(pos+D); out = sign*(cum-emitted)
//   (D rounded integer; final total D; q=12 emits chunks of 12: total = q*ceil(D/q - 0.5))

// ---- physics multi-event / adaptive / flick / cap ----
// D_i = (|delta_i|/120)*step * (1 + (clamp(am,1,20)-1)*min(b_i/mv,1)^2); b_i = rolling budget (see §8.2; open)
// adaptive: Pulse until burst threshold, then Physics targets; totals = Physics for >=2 events
// flick: if gesture recognised (4-event accelerating burst; see §8.4) add extra target distance (~360 cap, scaled)
// max_speed_px_s: cap output rate at max_speed_px_s units/s (lengthens trajectory; only when >0)
// coast brake: reverse while pending && at-lastEventAt >= 160 -> cancel remaining & drop event
```

## 12. Not fully inferable / open (and how vectors cover them)
- **Physics multi-event budget `b_i` / rolling step dynamics**: factor form and state layout verified; exact recurrence for `b_i` and the per-step impulse integration are not fitted. Covered by totals/tables + vectors (`physics_rolling_*`, `physics_flick_*`, `adaptive_2x50/3x50/rolling`).
- **Physics transition-step blend** between exponential and linear decel in single detent (`v*=0.65*v0`; T=50 step3 vs T=100 step6 edge); H field role. Single-detent trace otherwise exact; vectors pin default + T sweep cases.
- **Adaptive switch predicate & in-flight Pulse→Physics handoff** (velocity/energy based; totals exact, trajectories before/after switch approximate; 3×@200 edge -438 vs -439).
- **Flick trigger predicate and extra-magnitude formula** (empirical table; trigger = 4-event accelerating gesture, extra capped ~360 units; `flick.rs`).
- **`detent_cadence` legacy emission path** (totals = Physics; rows differ; state v/target identical).
- **High-res soft knee / grab grace / high_res_threshold / screen_span_scale**: RESOLVED — high-res kind=1 is reachable by patching the wrapper's hardcoded kind byte (`SMOOTHSCROLL_HIGHRES=1`); 104 high-res vectors are row-exact. `high_res_threshold` is ignored by WASM; see §8.5.
- **max_speed_px_s per-step cap integration** (units = output units/s; rate clamp + deceleration shape open).
- **Exact-integer boundary behavior of legacy cumulative quantization** (§3.3): caused by incremental f64 accumulator; closed form is exact for non-boundary samples; vectors include boundary cases (Linear unit T220@120Hz t=100, T550@120Hz t=50, dt=1 T220).
- **Coast-brake 160 ms threshold**: constant across modes at T=220; T-dependence untested.
- **Physics T clamp** for single (T=2000 identical to T=1000) and whether T affects multi-event.
- **Physics multi-event `b_i` cascade / `out_off` bookkeeping** (verified target model; recurrence constants 0.3/0.7/0.693/gap; see phys-notes R1) and **adaptive in-flight handoff**, **flick trigger**.
- **update_settings mid-flight**: changing a physics-related field drops pending motion; exact field set untested.
- **Delta rejection threshold** between 65536 and 100000 (`-65536` works D=78643; `-100000` emits nothing).
- **reset()/update_settings() mid-flight**, horizontal with physics, `animation_time_ms` non-integer rejection details; not exhaustively probed.
- **Tail_to_head_ratio effects on Physics** (only Pulse/Exponential legacy tested).
- **Per-step output clamp ±480** (from f3 C) — verify on huge-delta vectors (`legacy_delta_minus12000_per_step_clamp`).
