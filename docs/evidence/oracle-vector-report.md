# Oracle vector comparison (normal + high-resolution input)

Commands:
`cargo test -p smoothscroll-core --test oracle_vectors -- --nocapture`
`cargo test -p smoothscroll-core --test oracle_highres_vectors -- --nocapture`

Harnesses: `crates/smoothscroll-core/tests/oracle_vectors.rs`,
`crates/smoothscroll-core/tests/oracle_highres_vectors.rs`.

Data: `research/engine/vectors.json` (70 normal-input scenarios) and
`research/engine/highres_vectors.json` (104 kind=1 high-resolution scenarios),
all generated from the real v1.41 `smoothscroll_core_bg-*.wasm` with the same
event ordering and 120 Hz stepping.

## Summary

```
SUMMARY totals 70/70 rows exact 70/70 (rows mismatched 0)
HIGHRES SUMMARY totals 104/104 rows exact 104/104 (rows mismatched 0)
```

* **Every total distance matches the oracle exactly** (70/70 normal,
  104/104 high-res; 174/174).
* **Every per-step trace matches row-for-row** (70/70 normal, 104/104
  high-res; 174/174). Both tests assert totals and rows.
* Normal-input coverage includes: single/multi-event Physics and Adaptive
  retargeting, flick on/off and non-flick bursts, `max_speed_px_s` single-cap
  and rolling (plateau + drain tail), q=12 chunk timing, all legacy/Pulse
  rolling sequences (`12×50`, `4×20`, `3×50`, `accel5/mv10`, cadence),
  legacy/pulse boundary cases (`Linear` T100/T220/T550, `dt=1`, `delta=-10`,
  `easing disabled`), reversals, coast brake, horizontal axes, reverse-wheel,
  and `suspend_v3_motion` fallback.
* High-res kind=1 coverage: soft-knee velocity estimator and boost, slow-gap
  499/500 boundaries, reversals, boost 0/2/4, quad deltas, flick (disabled),
  Adaptive (forced Physics), legacy/cadence/physics/adaptive stop grace
  (three20, roll7x20, roll12x50, slow gaps, >300 threshold, single 300/301
  boundary, events during active drains, repeated triggers), legacy vs Twelve
  precision, quadratic q=12 quantisation, screen-span 500/1200/2160 heights,
  horizontal high-res, `max_speed_px_s` caps on every motion mode, and the
  14400/115200 pending-distance overflow reset.

## High-resolution input path — how it was measured

The shipped wrapper hardcodes the input-kind byte (`arg1+9`, stack offset 21)
to `0`, so unmodified `on_wheel`/`on_hwheel` only exercise the normal path.
The WASM itself contains the full kind=1 path. Setting
`SMOOTHSCROLL_HIGHRES=1` makes `research/engine/oracle.js` patch two exact
instruction sites (`200341003a001520034100360011` → byte +3 = 1) in
`wasmengine_on_wheel` and `wasmengine_on_hwheel`; the same oracle then
measures the real high-res behavior. The high-res trace also exposed two
normal-mode corrections that are now shared: the legacy acceleration velocity
state decays on the **frame clock** (`e^(−0.693·dt/200)` every step), and the
Physics baseline is `pos = −(D − q)` (q=1 → −(D−1), q=12 → −(D−12)) with
unified emission `q·floor((pos + D)/q)`.

### High-res verified behavior (`crates/smoothscroll-core/src/engine.rs`)

* **Soft-knee:** only for `InputSource::HighResWheel` (kind=1); estimator
  updated on each high-res event from the previous high-res event (same
  direction, elapsed 0..=499 ms; >499 ms or sign mismatch resets), factor
  `1 + min(boost,4)·v/(v+800)` applied after acceleration target and
  `speed_scale`, before screen span. `high_res_threshold` is ignored by the
  WASM entirely (no memory/parser field).
* **Flick:** never armed or applied on high-res events.
* **Adaptive:** high-res Adaptive skips the Pulse phase and starts directly
  in Physics; rows equal Physics.
* **Screen span:** shared ctx factor `clamp(monitor_height_px/1080, 0.85,
  1.35)` (oracle tested via ctx+56 override) multiplies distance after the
  soft knee; host supplies the height mapping.
* **Stop grace (axis+448/477):** timer accumulates `dt` only while pending,
  resets to 0 on every wheel event, triggers strictly when
  `timer > grace_ms && pending > 300`. Legacy/cadence drains a fresh 300-unit
  `ExponentialOut` T=100 tail=5 segment with `rem=300` (not `D−q`), preserving
  the signed quantizer carry for default precision and resetting it for
  explicit Twelve/Fine; physics/adaptive drains a fresh `PhysState`
  (target=300, `pos=−300`, `v0=|ph.v|` clamped 300..28800,
  `V=max(600/l34, v0)`, `t0=min(0.55·300/V, 0.075)`,
  `H=clamp((clamp(600/v0,0.04,1))/10, 0.008, 0.02)`, then Exp→Linear).
  Events arriving during an active drain retarget the drain state normally.
* **Overflow reset:** high-res pending target travel above 14400 units
  (Physics/Adaptive) or 115200 (legacy/cadence) resets the axis and drops the
  triggering event (verified by the roll12x50 boost4 reset).
* **`max_speed_px_s`:** per-step rate budget with fractional carry for every
  motion mode; after natural finish the un-emitted remainder drains
  geometrically with time constant 45 ms and a 2-unit final snap using the
  unrounded raw remainder.

## What was ported in this pass (`crates/smoothscroll-core/src/engine.rs`)

### Physics (`PhysState`)

* **Retarget re-initialisation:** `target += D_new; pos -= D_new`; then
  * `V = clamp(max(2R/T_eff, min(b·D_new, cap)), 0, 28800)` — `max_speed_px_s`
    clamps only the measured-velocity boost, not the `2R/T` floor;
  * `t0 = min(clamp(1.5·gap_ms, 0.04, 0.12), 0.55·R / max(v_old, V))`;
    a cold first event (gap 0) uses `min(0.04, 0.275·T_eff)` instead
    (verified for T=50/100/150/220/440/1000/2000 single-event probes);
  * `H = clamp(T_eff/10, 0.008, 0.02)`;
  * ramp `v_old → V` with time constant `H`, then exponential decay with
    `λ = 0.675·v_ramp/(R − d_ramp)`, `v* = 0.65·v_ramp`, `a = v*·λ`, linear
    decel and snap at `pos = 0`.
* **f59 estimator continuation:** only pending reversals (or gap ≥ 500 ms)
  reset the budget estimator; a reversal after settle keeps it, matching the
  measured `t0 = 0.55R/V` profile (`coast_physics_gap260_normal`).
* **`max_speed_px_s`:** per-step budget carry (`+456`), `budget = carry +
  cap·dt/1000`, clamp to `floor(budget)` and carry `budget − out`; reset carry
  to `1.0` when not rate-limited. After `pos = 0`, the un-emitted backlog drains
  geometrically with `1 − exp(−dt/45 ms)` (`max(1, floor(R·k))` per quantum).
  This yields the exact cap-1000 pattern and the 419-row cap-4000 rolling
  trace, including the 45 ms drain tail.

### Adaptive

* Pulse until a follow-up event within `gap ≤ 100 ms`; then hand-off creates a
  Physics state with `target = ΣD_i`, `pos = −(target − pulse_raw)` (Pulse
  residual preserved), `v` starting at `V`; later events use Physics retarget.

### Flick

* Arm on the 4th accelerating event (`extra = min(0.25·D_burst, 360)`,
  animation-time gate, 5th-event quick/slow rules); apply after ≥ 100 ms of
  silence, adding the extra to `target`/`pos` and switching to exponential
  decay `λ = 0.675·v/R`.

### Legacy / Pulse ring and quantizer

* Per-segment ring entry: `rem` (`D − q` for the batch's first segment, full
  `D` for follow-ups), accumulated `elapsed_ms` (repeated `dt` addition, `+176`)
  and previous eased progress `E_prev`; per step
  `δ = (E_new − E_prev)·rem/(1 − E_prev)` (`rem` when the denominator is ~0),
  `rem ← rem − δ`.
* Signed residual quantizer per edge: baseline `q` at batch start;
  `l = Σδ + residual`, `out = q·trunc(l/q)`, `residual = l − out` (clamped
  ±480). This reproduces exact f64 boundary behaviour (Linear T100/T220/T550,
  `dt=1`, q=12 chunk boundaries, multi-event rolling).
* `D ≤ q` legacy detent completes on its first step (`delta −10` q=12 → one
  `−12` step); final rounding `q·ceil(ΣD/q − 0.5)`.
* `suspend_v3_motion` / non-V3 route forces legacy `QuinticOut` + q=12 even
  when Physics and Fine precision were selected.

### Previously ported (unchanged in this pass)

* f59 target-budget estimator and V3 distance (`D = rawD·(1 + x²(am−1))`),
  legacy acceleration recurrence, single-detent Physics profile, coast brake /
  reversal / cancel-pending / ±480 clamp, legacy `detent_cadence`, q=120
  whole-notch output, instant mode.

## Remaining approximations (outside the WASM oracle)

No WASM motion-math approximation remains in the vector harness. Remaining
non-oracle areas are host-side only: monitor-height sampling and mapping to
the span factor, touchpad/high-res/normal input classification, hook and timer
pacing, process/monitor/profile routing, and the A/B comparison UI. The
`high_res_threshold` config field is retained for schema compatibility but is
ignored by the WASM and the native engine.
