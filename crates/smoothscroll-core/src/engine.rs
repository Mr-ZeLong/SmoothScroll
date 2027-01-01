//! Motion engine: Legacy/Pulse easing sampler plus Engine V3 Physics/Adaptive
//! motion, precision quantisation, reversal, coast brake, flick momentum,
//! high-resolution wheel shaping, max-speed cap and whole-notch output.
//!
//! Legacy/Pulse and the quantisation rules reproduce the behaviour measured
//! from the real v1.41 WASM engine (see `docs/research/engine-v3.md`):
//!
//! * every wheel event starts an independent segment lasting `T` ms;
//! * a segment's cumulative target magnitude is
//!   `q * floor(1 + (D - q) / q * ease(p))`, with `q = 1` (Fine), `12`
//!   (Legacy/V3) or `120` (whole notches); the final step flushes to `D`;
//! * same-direction segments layer additively; an opposite-direction event
//!   cancels remaining travel and starts a fresh batch from the current
//!   position;
//! * `coast_brake_on_reversal` drops an opposing event that arrives at least
//!   160 ms after the previous wheel event and stops the old motion;
//! * Physics uses a quadratic ease-out and a cadence-driven acceleration ramp;
//!   Adaptive selects Pulse for isolated/slow detents and Physics for rolling
//!   or high-resolution input;
//! * `max_speed_px_s` caps emitted output speed (carrying the remaining travel
//!   to later frames; the WASM/frontend floor is 600 px/s, see
//!   [`MIN_SPEED_CAP_PX_S`]; zero/negative/non-finite means unlimited, and
//!   `sanitize` normalises those to `None`) and `MAX_STEP_OUTPUT` mirrors the
//!   WASM ±480 clamp;
//! * `PreserveWholeNotches` is a compatibility output (V3 off, legacy motion)
//!   that emits only whole 120-unit steps and preserves the input notch count:
//!   acceleration is skipped and each event's unaccelerated distance is rounded
//!   to whole notches (minimum one). Under a speed cap the rate budget
//!   accumulates until a whole notch is affordable, so the total is preserved
//!   and output stays whole-notch;
//! * events delivered before the next tick are coalesced into the pending
//!   target (retargets use the velocity at the last completed step), matching
//!   the WASM's same-frame behaviour.

use crate::easing::ease;
use crate::mode::{Axis, EffectiveConfig, EngineMode, InputSource};
use crate::settings::{sanitize_animation_time_ms, EasingMode};

/// Maximum absolute units emitted in one step (same clamp as the WASM engine).
pub const MAX_STEP_OUTPUT: i32 = 480;
/// High-res stop-grace drain distance in the WASM (f52 target = ±300).
const GRACE_TAIL_UNITS: f64 = 300.0;
/// A standard wheel detent in raw units.
pub const WHEEL_DETENT: f64 = 120.0;
/// Coast-brake reversal threshold measured in the real engine.
pub const COAST_BRAKE_GAP_MS: f64 = 160.0;
/// Largest queued-target *time* allowed by the pending-target bound for a
/// Physics/Adaptive batch when `max_speed_px_s` is active: the queued target
/// is capped at `cap * MAX_CAP_TAIL_PHYSICS_S`, so the post-input tail is at
/// most ~13 s at the 600 px/s speed floor (and at most
/// `14400 / cap <= 13 s` for any cap >= 1108).
///
/// Oracle-pinned floor: `hr_physics_cap1000_roll7x20_boost4` queues 12 184
/// units at cap 1000 px/s (12.18 s) before the last event, so this constant
/// must stay above 12.18 s; `physics_rolling_12x50_cap4000` needs 2.77 s.
const MAX_CAP_TAIL_PHYSICS_S: f64 = 13.0;
/// Same time bound for ring (legacy/Pulse/whole-notch) batches. The recorded
/// engine behaviour keeps much longer capped tails here:
/// `hr_legacy_cap1000_roll7x20_boost4` queues 30 029 units at cap 1000 px/s
/// (30.03 s), and the floor-600 trace in `speed_cap_floor_600_matches_oracle`
/// needs 8.64 s at cap 600 px/s. This constant therefore must stay above
/// 30.03 s; it still bounds the 115 200-unit legacy limit (which drained in
/// up to 192 s at 600 px/s) to 32 s at any cap >= 3600, and to 32 s
/// (`cap * 32`) at lower caps.
const MAX_CAP_TAIL_RING_S: f64 = 32.0;
/// Largest `|delta|` accepted by [`ScrollEngine::on_wheel`]. Platform wheel
/// events carry a signed `i32` delta (mouse-wheel messages a signed 16-bit
/// delta); larger finite API values are clamped to ±`i32::MAX` so queued travel
/// is always governed by the per-axis pending-target bound rather than
/// saturating `i64`/`f64` arithmetic ([`MAX_STEP_OUTPUT`] still caps each
/// emitted step).
pub const MAX_WHEEL_DELTA: f64 = i32::MAX as f64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineOutput {
    pub axis: Axis,
    pub delta: i32,
}

#[derive(Clone, Debug)]
struct Segment {
    /// Elapsed time accumulated by `dt_ms` on each step (the oracle's +176
    /// field). Using repeated addition (not `now - start`) reproduces the
    /// oracle's f64 boundary behaviour at exact integer progress points.
    elapsed_ms: f64,
    duration_ms: f64,
    /// Legacy ring entry state: remaining distance (`D - q` initially) and the
    /// previous eased progress. The oracle advances each segment by
    /// `delta = (E_new - E_old) * rem / (1 - E_old)` and accumulates the deltas.
    legacy_rem: f64,
    legacy_e_prev: f64,
    /// Quantised target magnitude (positive).
    distance: f64,
    sign: f64,
    easing: EasingMode,
    tail: f64,
    animation_easing: bool,
    instant: bool,
}

impl Segment {
    fn progress(&self) -> f64 {
        if self.instant || self.duration_ms <= 0.0 {
            return 1.0;
        }
        (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0)
    }

    fn raw_target(&self, p: f64, q: f64) -> f64 {
        if self.instant {
            return self.distance;
        }
        let e = ease(self.easing, p, self.tail, self.animation_easing);
        q + (self.distance - q) * e
    }

    /// Whether this segment can be dropped from the ring without changing any
    /// future output ("finished and inert").
    ///
    /// A non-instant segment reaches `p == 1.0` on the step where
    /// `elapsed_ms >= duration_ms` and stays there (`elapsed_ms` only grows).
    /// At that point `legacy_e_prev` has just been set to `ease(..., p = 1.0)`,
    /// which is the same value every later step recomputes, so the next
    /// `delta = (e_new - e_prev) * rem / (1 - e_prev)` is a signed zero when
    /// the `one_minus_old > 1e-12` branch is taken (ExponentialOut, whose
    /// `e(1) < 1`). For the normalized curves (`e(1) == 1.0`), `one_minus_old`
    /// is zero and the next step takes the `rem` branch, flushing any rounding
    /// residual left in `legacy_rem`; the segment is only inert once that
    /// residual is exactly zero. An inert segment's delta is therefore `±0.0`
    /// on every later step, which is an exact identity when accumulated into
    /// `legacy_delta` (it also leaves non-finite state untouched so oracle
    /// edge cases cannot change).
    ///
    /// Instant segments are skipped by the delta loop entirely; they only
    /// contribute `distance` (handoff `pulse_raw`) and the `any_instant` flag,
    /// both preserved by compaction.
    fn is_inert_finished(&self) -> bool {
        if self.instant {
            return true;
        }
        // NaN duration/elapsed never compares true and is never pruned.
        let finished = self.elapsed_ms >= self.duration_ms && self.progress() >= 1.0;
        if !finished {
            return false;
        }
        // Only prune state whose future delta is provably a signed zero.
        if !self.legacy_rem.is_finite() || !self.legacy_e_prev.is_finite() || !self.sign.is_finite()
        {
            return false;
        }
        if 1.0 - self.legacy_e_prev > 1e-12 {
            // Future e_new equals legacy_e_prev: numerator is exactly 0.0.
            true
        } else {
            // e(1) == 1.0: next step flushes `rem`; inert once it is zero.
            self.legacy_rem == 0.0
        }
    }
}

#[derive(Clone, Debug, Default)]
struct AccelState {
    // Legacy acceleration bookkeeping (non-cadence legacy / Pulse paths).
    last_event_ms: Option<f64>,
    last_dir: i8,
    burst_events: u32,
    ewma_interval_ms: Option<f64>,
    extra: f64,
    velocity: f64,
    // Exact f59 budget estimator state (axis +136..+188 in the WASM).
    // Used for Engine V3 Physics, Adaptive and detent-cadence target distances.
    est_valid: bool,
    est_last_at: f64,
    est_notches: f64,
    est_elapsed: f64,
    est_b: f64,
    est_last_abs_delta: f64,
    est_last_mode: i32,
    // High-resolution input soft-knee estimator (axis +432, +144, +464):
    // v = 0.3 * (|delta|/120 * step_px) / gap_s
    //     + 0.7 * v_old * exp(-0.693 * gap_s / 200)
    // updated only for consecutive same-direction HighResWheel events 1..499 ms
    // apart. `hr_mode` remembers that the previous event used the high-res path.
    hr_mode: bool,
    hr_last_at: Option<f64>,
    hr_last_dir: i8,
    hr_vel: f64,
    // Flick momentum gesture tracker (R3).
    flick_count: u32,
    flick_last_at: f64,
    flick_last_gap: f64,
    flick_burst_d: f64,
    flick_armed: bool,
    flick_applied: bool,
    flick_extra: f64,
}

impl AccelState {
    fn reset_burst(&mut self) {
        self.burst_events = 0;
        self.ewma_interval_ms = None;
        self.extra = 0.0;
        self.velocity = 0.0;
        self.est_valid = false;
        self.est_last_at = 0.0;
        self.est_notches = 0.0;
        self.est_elapsed = 0.0;
        self.est_b = 0.0;
        self.est_last_abs_delta = 0.0;
        self.est_last_mode = 0;
        self.hr_mode = false;
        self.hr_last_at = None;
        self.hr_last_dir = 0;
        self.hr_vel = 0.0;
        self.flick_count = 0;
        self.flick_last_at = 0.0;
        self.flick_last_gap = f64::INFINITY;
        self.flick_burst_d = 0.0;
        self.flick_armed = false;
        self.flick_applied = false;
        self.flick_extra = 0.0;
    }

    fn reset_flick(&mut self) {
        self.flick_count = 0;
        self.flick_last_gap = f64::INFINITY;
        self.flick_burst_d = 0.0;
        self.flick_armed = false;
        self.flick_applied = false;
        self.flick_extra = 0.0;
    }

    /// Exact f59 event-path budget estimator (Physics / Adaptive / cadence):
    /// b_new = lerp(b_old, clamp(|notches|*1000/gap, 0, mv), 1-exp(-gap/80))
    /// and the +-11520 notch accumulator is reset after each velocity update.
    /// Returns `(b, elapsed_gap_ms)`.
    fn estimate_event(&mut self, at: f64, delta: f64, mode: i32, mv: f64) -> (f64, f64) {
        let mv = if mv.is_finite() && mv > 0.0 {
            mv.clamp(5.0, 50.0)
        } else {
            20.0
        };
        let elapsed = if self.est_valid && at >= self.est_last_at {
            at - self.est_last_at
        } else {
            0.0
        };
        let continue_burst = self.est_valid
            && at >= self.est_last_at
            && self.est_last_mode != 3
            && self.est_last_mode == (mode & 255)
            && elapsed < 500.0;
        if !continue_burst {
            self.est_last_abs_delta = 0.0;
            self.est_b = 0.0;
            self.est_elapsed = 0.0;
            self.est_notches = 0.0;
        } else if at > self.est_last_at {
            let target = (self.est_notches.abs() * 1000.0 / elapsed).clamp(0.0, mv);
            let alpha = 1.0 - (-elapsed / 80.0).exp();
            self.est_elapsed = elapsed;
            self.est_notches = 0.0;
            self.est_b += (target - self.est_b) * alpha;
        }
        self.est_notches = (self.est_notches + delta / WHEEL_DETENT).clamp(-11520.0, 11520.0);
        if mv >= 0.0 {
            self.est_last_mode = mode & 255;
            self.est_last_at = at;
            self.est_valid = true;
            self.est_b = self.est_b.clamp(0.0, mv);
        }
        (self.est_b, self.est_elapsed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhysPhase {
    /// Phase A: velocity ramps from the previous velocity toward V with
    /// time constant H (constant when v_start == V).
    Ramp,
    /// Exponential decay with lambda from v_ramp down to 0.65*v_ramp.
    Exp,
    /// Constant deceleration a = v* * lambda from v* down to zero.
    Linear,
}

/// Exact Engine V3 Physics integrator state (mirrors axis +200..+264).
/// Ported from measured oracle traces:
///   V = clamp(max(2R/T_eff, b*D_new), 0, 28800)
///   t0 = min(0.04, 0.275*T) for a batch's first event, else
///        min(clamp(1.5*gap_ms/1000, 0.04, 0.12), 0.55R / max(v_old, V))
///   H = clamp(T_eff/10, 0.008, 0.02)
///   lambda = 0.675 * v_ramp / (R - d_ramp)
#[derive(Clone, Debug)]
struct PhysState {
    target: f64,
    pos: f64,
    v: f64,
    /// Velocity at the last completed `integrate` step. Retargets use this as
    /// `v_old` instead of the in-progress profile velocity, so events that
    /// arrive before the next tick are coalesced the way the WASM does (the
    /// first event of a cold batch has no completed step yet, so `v_old = 0`).
    v_at_step: f64,
    phase: PhysPhase,
    t_remaining: f64,
    v_target: f64,
    h: f64,
    lambda: f64,
    v_star: f64,
    lin_a: f64,
    base: i64,
    sign: f64,
    q: u32,
    cap: Option<f64>,
    done: bool,
    d_new: f64,
    /// max_speed_px_s budget accumulator (oracle axis +456). Starts at 0;
    /// becomes 1.0 (sentinel "unused") whenever a step is not rate-limited.
    cap_carry: f64,
}

impl PhysState {
    const V_STAR_RATIO: f64 = 0.65;
    const LN_INV_RATIO: f64 = 0.4307829160924542; // ln(1 / 0.65); same f64 bits as the 17-digit form
    const LINEAR_DISTANCE_RATIO: f64 = 0.675; // 0.35 (exp) + 0.325 (linear)

    /// Initialise a fresh Physics batch from the first event (pos starts at
    /// -(D-1); v starts at V so phase A is constant). `gap_ms` is the elapsed
    /// time since the previous event in the same burst (0 for a first event).
    #[allow(clippy::too_many_arguments)]
    fn new_batch(
        d: f64,
        v_old: f64,
        gap_ms: f64,
        b: f64,
        base: i64,
        sign: f64,
        q: u32,
        cap: Option<f64>,
        animation_time_ms: f64,
    ) -> Self {
        let target = d;
        // Physics baseline: the first quantum sits in the residual, so pos
        // starts at -(D - q) (q=1 -> -(D-1), the earlier formula; q=12
        // verified against axis+224 in the q12 physics trace).
        let pos = -(d - q as f64).max(0.0);
        let mut st = PhysState {
            target,
            pos,
            v: 0.0,
            v_at_step: 0.0,
            phase: PhysPhase::Ramp,
            t_remaining: 0.0,
            v_target: 0.0,
            h: 0.0,
            lambda: 0.0,
            v_star: 0.0,
            lin_a: 0.0,
            base,
            sign,
            q,
            cap,
            done: false,
            d_new: d,
            cap_carry: 0.0,
        };
        // A cold first event (gap 0) uses the single-detent ramp; a new batch
        // after a settled reversal still carries the f59 gap and uses the
        // retarget bound below.
        st.init_retarget(v_old.max(0.0), gap_ms, b, animation_time_ms, gap_ms <= 0.0);
        st
    }

    /// Build the high-res stop-grace fast-drain state (WASM `f3` B97 branch):
    /// target ±300, pos initial -300 (not -(D-1)), constant-v ramp for
    /// t0 = min(0.55*300/v0, 0.075), H = clamp((clamp(600/v0, 0.04, 1))/10,
    /// 0.008, 0.02), v_target = min(max(600/l34, v0), 28800), then the standard
    /// Exp -> Linear profile computed from the remaining distance.
    fn from_grace_drain(
        target_units: f64,
        v0: f64,
        base: i64,
        sign: f64,
        q: u32,
        cap: Option<f64>,
    ) -> Self {
        let v0 = v0.clamp(300.0, 28800.0);
        let l34 = (600.0 / v0).clamp(0.04, 1.0);
        let h = (l34 / 10.0).clamp(0.008, 0.02);
        let v_target = (600.0 / l34).max(v0).clamp(0.0, 28800.0);
        let t0 = (0.55 * target_units / v_target).min(0.075);
        let v_start = v_target;
        let e = (-t0 / h).exp();
        let v_ramp = v_target - (v_target - v_start) * e;
        let d_ramp = v_target * t0 - (v_target - v_start) * h * (1.0 - e);
        let r2 = (target_units - d_ramp).max(1e-6);
        let lambda = (Self::LINEAR_DISTANCE_RATIO * v_ramp / r2).max(1e-6);
        let v_star = Self::V_STAR_RATIO * v_ramp;
        Self {
            target: target_units,
            pos: -target_units,
            v: v_start,
            v_at_step: 0.0,
            phase: PhysPhase::Ramp,
            t_remaining: t0,
            v_target,
            h,
            lambda,
            v_star,
            lin_a: v_star * lambda,
            base,
            sign,
            q,
            cap,
            done: false,
            d_new: target_units,
            cap_carry: 0.0,
        }
    }

    /// Re-initialise the velocity profile after a same-direction event has
    /// already updated `target`/`pos`. `v_old` is the velocity at the event.
    fn init_retarget(
        &mut self,
        v_old: f64,
        gap_ms: f64,
        b: f64,
        animation_time_ms: f64,
        first_event: bool,
    ) {
        // Shared sanitize/engine clamp (10..=2000, finite fallback for
        // NaN/inf): the oracle pins T=1 -> 10 and T=3000 -> 2000, and a
        // hand-built EffectiveConfig with a non-finite duration must not
        // poison the integrator (audit F7/F8).
        let t_ms = sanitize_animation_time_ms(animation_time_ms);
        let t_eff = (t_ms / 1000.0).clamp(0.01, 1.0);
        let h = (t_eff / 10.0).clamp(0.008, 0.02);
        let r = (-self.pos).max(0.0);
        // A cold event whose target is at most one output quantum (`pos` was
        // clamped to 0 by `-(D - q).max(0)`) has no remaining travel to
        // integrate. Without this guard `v` is 0 and `lambda` falls back to
        // 1e-6, leaving the profile in the Exp phase for days and keeping
        // `has_pending()` true. Snap straight to done; `step_phys` then emits
        // `final_magnitude` and clears the state.
        if r <= 1e-9 {
            self.v = 0.0;
            self.phase = PhysPhase::Linear;
            self.t_remaining = 0.0;
            self.v_target = 0.0;
            self.lambda = 1.0;
            self.v_star = 0.0;
            self.lin_a = 0.0;
            self.done = true;
            return;
        }
        // Target distance of the current event for the V floor (`b * D_new`).
        let d_new = self.d_new;
        // max_speed_px_s clamps the measured-velocity boost `b * D_new`
        // before the average-speed floor is applied (oracle: the baseline
        // 2R/T is never clamped, only the boost term).
        let mut v_boost = b * d_new;
        if let Some(cap) = self.cap {
            if cap > 0.0 {
                v_boost = v_boost.min(cap);
            }
        }
        let v = ((2.0 * r / t_eff).max(v_boost)).clamp(0.0, 28800.0);
        let denom = v_old.max(v).max(1.0);
        // A fresh batch uses the measured single-detent ramp
        // t0 = min(0.04, 0.275*T); retargets use the gap/velocity bound.
        let t0 = if first_event {
            (0.275 * t_eff).min(0.04)
        } else {
            (1.5 * gap_ms / 1000.0)
                .clamp(0.04, 0.12)
                .min(0.55 * r / denom)
        };
        let v_start = if v_old > 0.0 { v_old } else { v };
        let e = (-t0 / h).exp();
        let v_ramp = v - (v - v_start) * e;
        let d_ramp = v * t0 - (v - v_start) * h * (1.0 - e);
        let r2 = (r - d_ramp).max(1e-6);
        let lambda = (Self::LINEAR_DISTANCE_RATIO * v_ramp / r2).max(1e-6);
        let v_star = Self::V_STAR_RATIO * v_ramp;
        self.v = v_start;
        self.phase = PhysPhase::Ramp;
        self.t_remaining = t0;
        self.v_target = v;
        self.h = h;
        self.lambda = lambda;
        self.v_star = v_star;
        self.lin_a = v_star * lambda;
        self.done = false;
    }

    /// Build a Physics state from an Adaptive Pulse hand-off: the cumulative
    /// target is the sum of all exact V3 targets in the batch, the remaining
    /// distance is `target - pulse_raw` (preserving the Pulse residual), and
    /// the profile starts as a constant-V ramp (v_old = 0).
    #[allow(clippy::too_many_arguments)]
    fn from_handoff(
        target: f64,
        remaining: f64,
        d_new: f64,
        gap_ms: f64,
        b: f64,
        base: i64,
        sign: f64,
        q: u32,
        cap: Option<f64>,
        animation_time_ms: f64,
    ) -> Self {
        let mut st = PhysState {
            target,
            pos: -remaining.max(0.0),
            v: 0.0,
            v_at_step: 0.0,
            phase: PhysPhase::Ramp,
            t_remaining: 0.0,
            v_target: 0.0,
            h: 0.0,
            lambda: 0.0,
            v_star: 0.0,
            lin_a: 0.0,
            base,
            sign,
            q,
            cap,
            done: false,
            d_new,
            cap_carry: 0.0,
        };
        st.init_retarget(0.0, gap_ms, b, animation_time_ms, false);
        st
    }

    /// Accumulate a same-direction event and re-initialise the profile.
    /// `extra` is signed: speed/precision/soft-knee/screen-span reductions can
    /// make the final target smaller than the accelerated base (`d_base`).
    fn retarget(
        &mut self,
        d_base: f64,
        extra: f64,
        v_old: f64,
        gap_ms: f64,
        b: f64,
        animation_time_ms: f64,
    ) {
        let d = d_base + extra;
        self.target += d;
        self.pos -= d;
        self.d_new = d_base;
        self.init_retarget(v_old, gap_ms, b, animation_time_ms, false);
    }

    fn final_magnitude(&self) -> i64 {
        let q = self.q as f64;
        let m = if q <= 1.0 {
            (self.target - 0.5).ceil().max(0.0)
        } else {
            q * ((self.target / q - 0.5).ceil().max(0.0))
        };
        m.round() as i64
    }

    fn cumulative_magnitude(&self) -> i64 {
        let q = self.q as f64;
        let final_mag = self.final_magnitude() as f64;
        if self.done || self.pos >= 0.0 {
            return final_mag.round() as i64;
        }
        // Unified cumulative law: emitted = q * floor((pos + target) / q),
        // with the initial pos = -(D - q) contributing the baseline quantum.
        // q=1 reduces to floor(pos + target); q=12 verified per step against
        // axis+224+target in the precision-twelve physics trace.
        let x = self.pos + self.target;
        let m = if q <= 1.0 {
            (x + 1e-9).floor()
        } else {
            q * ((x / q + 1e-9).floor())
        };
        m.clamp(0.0, final_mag).round() as i64
    }

    /// Advance the exact phase model by `dt_ms` and advance `pos`/`v`.
    fn integrate(&mut self, dt_ms: f64) {
        if self.done {
            return;
        }
        let mut rem = (dt_ms / 1000.0).max(0.0);
        let mut guard = 0;
        while rem > 1e-12 && !self.done && guard < 4 {
            guard += 1;
            match self.phase {
                PhysPhase::Ramp => {
                    let a = rem.min(self.t_remaining);
                    let e = (-a / self.h).exp();
                    let dv = self.v_target - self.v;
                    self.pos += self.v_target * a - dv * self.h * (1.0 - e);
                    self.v = self.v_target - dv * e;
                    self.t_remaining -= a;
                    rem -= a;
                    if self.t_remaining <= 1e-9 {
                        self.phase = PhysPhase::Exp;
                        self.t_remaining = Self::LN_INV_RATIO / self.lambda;
                    }
                }
                PhysPhase::Exp => {
                    let a = rem.min(self.t_remaining);
                    let e = (-self.lambda * a).exp();
                    let vnew = self.v * e;
                    self.pos += (self.v - vnew) / self.lambda;
                    self.v = vnew;
                    self.t_remaining -= a;
                    rem -= a;
                    if self.t_remaining <= 1e-9 {
                        self.phase = PhysPhase::Linear;
                        self.t_remaining = 1.0 / self.lambda;
                    }
                }
                PhysPhase::Linear => {
                    if rem >= self.t_remaining - 1e-12 {
                        self.pos = 0.0;
                        self.v = 0.0;
                        self.done = true;
                        rem = 0.0;
                    } else {
                        let a = rem;
                        let vnew = (self.v - self.lin_a * a).max(0.0);
                        self.pos += self.v * a - 0.5 * self.lin_a * a * a;
                        self.v = vnew;
                        self.t_remaining -= a;
                        rem = 0.0;
                    }
                }
            }
        }
        self.v_at_step = self.v;
    }
}

#[derive(Clone, Debug)]
/// Per-axis motion state.
///
/// State invariant: at most one motion representation is active at a time.
/// * Physics/Adaptive (non-instant) batches live in `phys` (the ring
///   `segments` is empty; `final_target` is derived from `phys.base` and
///   `phys.final_magnitude()`).
/// * Legacy/Pulse/whole-notch batches, and instant batches of any mode, live
///   in `segments` (`phys` is `None`; `final_target` is derived from
///   `base + batch_sign * flush_magnitude()`).
///   Long rolling bursts are bounded by prefix-compacting finished, inert
///   segments into a single synthetic done-segment after every ring step
///   (`compact_finished_segments`): with a steady animation duration,
///   `segments` never grows with the number of events in a burst, only with
///   the segments still in flight (plus the done-accumulator and at most one
///   newly finished leading segment). Finished segments that finish out of
///   order behind an in-flight segment (only possible when the duration
///   changes mid-batch) stay in place until the prefix reaches them, keeping
///   the handoff distance order exact; they are still bounded by the
///   in-flight window. Compaction never empties a non-empty ring, so the
///   batch-open / speed-cap drain / `has_pending` meaning of
///   `segments.is_empty()` is unchanged.
/// * `reset_batch` (also called on `step_phys` completion) resets `phys`,
///   `segments` and the batch summary fields together, so an idle axis has
///   `emitted == final_target`, `phys.is_none()` and empty `segments`.
///
/// `batch_physics` is true for Physics/Adaptive batches (state or instant);
/// on the ring path it only occurs for instant Physics batches, where it
/// keeps the legacy grace drain and carry accounting from rewriting the
/// instant output.
struct AxisState {
    segments: Vec<Segment>,
    /// Signed emitted total when the current batch started.
    base: i64,
    /// Signed sign of the current batch (+1 / -1 / 0).
    batch_sign: f64,
    /// Quantisation of the current batch.
    quantum: u32,
    /// Signed target magnitude sum of the batch (un-floored).
    batch_magnitude: f64,
    /// Whether the current batch is using the Physics profile.
    batch_physics: bool,
    /// Whether any event in the current ring batch came from the high-res
    /// input path. The WASM high-res path pins its capped ring output to the
    /// remaining target (the oracle vectors); wheel/touchpad Legacy/Pulse
    /// batches follow the natural per-step eased demand instead.
    batch_high_res: bool,
    /// Signed final integer target of the batch.
    final_target: i64,
    /// Signed cumulative output emitted on this axis.
    emitted: i64,
    max_speed_cap: Option<f64>,
    phys: Option<PhysState>,
    /// Legacy emission quantizer carry (signed; one baseline quantum per
    /// segment is added at event creation).
    legacy_residual: f64,
    accel: AccelState,
    /// High-res stop grace: timer (dt steps elapsed since the last high-res
    /// event, axis+448), configured grace and whether the last event was
    /// high-res (axis+477 == 1).
    hr_active: bool,
    hr_grace_ms: f64,
    hr_grace_elapsed_ms: f64,
    /// High-res drain carry rule: coarse legacy (default precision) keeps the
    /// signed quantizer carry across f52; explicit Twelve precision resets it.
    hr_precision_legacy: bool,
    /// Per-step max-speed rate-budget carry for ring (legacy/cadence) modes,
    /// mirroring PhysState::cap_carry.
    cap_carry: f64,
}

impl Default for AxisState {
    fn default() -> Self {
        Self {
            segments: Vec::new(),
            base: 0,
            batch_sign: 0.0,
            quantum: 1,
            batch_magnitude: 0.0,
            batch_physics: false,
            batch_high_res: false,
            final_target: 0,
            emitted: 0,
            max_speed_cap: None,
            phys: None,
            legacy_residual: 0.0,
            accel: AccelState::default(),
            hr_active: false,
            hr_grace_ms: 0.0,
            hr_grace_elapsed_ms: 0.0,
            hr_precision_legacy: true,
            cap_carry: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScrollEngine {
    axes: [AxisState; 2],
}

#[derive(Clone, Copy, Debug)]
struct EventParams<'a> {
    effective: &'a EffectiveConfig,
    source: InputSource,
    delta: f64,
    at_ms: f64,
}

impl ScrollEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.axes = [AxisState::default(), AxisState::default()];
    }

    pub fn has_pending(&self) -> bool {
        self.axes
            .iter()
            .any(|a| !a.segments.is_empty() || a.phys.is_some() || a.emitted != a.final_target)
    }

    /// Feed one routed wheel event. `delta` is signed after routing (direction,
    /// touchpad scaling and speed scale already resolved); `at_ms` is a
    /// monotonic millisecond timestamp.
    ///
    /// The engine consumes only the resolved `EffectiveConfig`; route
    /// diagnostics (`RouteDecision::flags`) are not passed through.
    ///
    /// Invalid API input is contained: non-finite `delta` or `at_ms` is
    /// ignored (a NaN/∞ timestamp would otherwise poison the acceleration
    /// estimators for the rest of the session), and `|delta|` is clamped to
    /// [`MAX_WHEEL_DELTA`] so extreme finite deltas cannot overflow the target
    /// arithmetic or queue effectively-unbounded travel. Platform events
    /// already satisfy both limits.
    pub fn on_wheel(
        &mut self,
        axis: Axis,
        delta: f64,
        at_ms: f64,
        effective: &EffectiveConfig,
        source: InputSource,
    ) {
        if !delta.is_finite() || !at_ms.is_finite() || delta.abs() < 1e-9 {
            return;
        }
        let delta = delta.clamp(-MAX_WHEEL_DELTA, MAX_WHEEL_DELTA);
        let params = EventParams {
            effective,
            source,
            delta,
            at_ms,
        };
        self.axes[axis_index(axis)].on_event(params);
    }

    /// Advance every axis to `now_ms` and return wheel deltas to emit.
    ///
    /// `dt_ms` is the elapsed time since the previous step and is used for the
    /// `max_speed_px_s` cap. Callers must use the same monotonic clock as the
    /// event timestamps.
    ///
    /// This convenience wrapper allocates a fresh `Vec` on every emitting
    /// frame. Hot paths that step continuously (the engine worker, tests that
    /// measure timing) should reuse a buffer with [`Self::step_into`] instead;
    /// the engine itself performs no allocation per step.
    pub fn step(&mut self, dt_ms: f64, now_ms: f64) -> Vec<EngineOutput> {
        let mut out = Vec::new();
        self.step_into(dt_ms, now_ms, &mut out);
        out
    }

    /// Advance every axis to `now_ms`, writing this step's non-zero wheel
    /// deltas into `out`.
    ///
    /// `out` is cleared first, so a buffer reused across frames can be passed
    /// directly without a separate `clear()`; at most one [`EngineOutput`] per
    /// axis is pushed, in vertical-then-horizontal order, and its capacity is
    /// kept for the next call. Behaviour is otherwise identical to
    /// [`Self::step`].
    pub fn step_into(&mut self, dt_ms: f64, now_ms: f64, out: &mut Vec<EngineOutput>) {
        out.clear();
        let now = now_ms;
        let dt = dt_ms.max(0.0);
        for (i, state) in self.axes.iter_mut().enumerate() {
            let axis = if i == 0 {
                Axis::Vertical
            } else {
                Axis::Horizontal
            };
            if let Some(delta) = state.step(now, dt) {
                if delta != 0 {
                    out.push(EngineOutput { axis, delta });
                }
            }
        }
    }
}

fn axis_index(axis: Axis) -> usize {
    match axis {
        Axis::Vertical => 0,
        Axis::Horizontal => 1,
    }
}

/// Minimum effective `max_speed_px_s`; re-exported from [`crate::settings`],
/// where the v1.41 measurement notes and the matching `sanitize` floor live.
/// Zero, negative and non-finite values are "unlimited" (`None`), matching the
/// WASM.
pub use crate::settings::MIN_SPEED_CAP_PX_S;

fn effective_speed_cap(cap: Option<f64>) -> Option<f64> {
    cap.filter(|c| c.is_finite() && *c > 0.0)
        .map(|c| c.max(MIN_SPEED_CAP_PX_S))
}

/// Spend a per-step rate budget and return the magnitude that may be emitted
/// this step, updating `carry`.
///
/// * q < 120: byte-for-byte the WASM budget (`out = min(desired, limit)`; when
///   the limit is hit the fractional remainder is carried, otherwise carry
///   resets to the 1.0 "unused" sentinel).
/// * q == 120 (`PreserveWholeNotches`): only whole 120-unit notches may be
///   emitted. The budget accumulates until it can fund a whole notch (so a
///   low cap emits one -120 step every 120 / (cap * dt) frames instead of
///   splitting the notch into 16/17-unit chunks). The total is unchanged; it
///   just drains in whole-notch steps. Unspent budget is only banked while
///   there is unmet demand, so idle-until-a-whole-notch cannot overrun the cap.
fn cap_limited_magnitude(
    desired_abs: i64,
    limit: i64,
    quantum: u32,
    budget: f64,
    carry: &mut f64,
) -> i64 {
    if quantum >= 120 {
        let allowed = (limit.min(MAX_STEP_OUTPUT as i64) / 120) * 120;
        if desired_abs == 0 {
            *carry = 1.0;
            0
        } else if allowed == 0 {
            // Rate-limited while saving up for a whole notch: bank the full
            // budget so later frames can fund 120 units.
            *carry = budget;
            0
        } else if desired_abs >= allowed {
            *carry = budget - allowed as f64;
            allowed
        } else {
            *carry = 1.0;
            desired_abs
        }
    } else if desired_abs >= limit {
        *carry = budget - limit as f64;
        limit
    } else {
        *carry = 1.0;
        desired_abs
    }
}

impl AxisState {
    fn on_event(&mut self, p: EventParams<'_>) {
        let dir: i8 = if p.delta >= 0.0 { 1 } else { -1 };
        let dirf = dir as f64;
        let at = p.at_ms;
        let eff = p.effective;
        // Boundary guard for `animation_time_ms` (audit F7/F8): the same
        // helper as `sanitize` clamps to 10..=2000 and falls back to a finite
        // default for NaN/inf, so a hand-built `EffectiveConfig` cannot poison
        // the Physics integrator (NaN `pos`/`h` -> Exp phase for days) or make
        // a ring segment never finish. Finite in-range values are unchanged
        // (oracle T=1->10 and T=3000->2000 stay exact).
        let anim_ms = sanitize_animation_time_ms(eff.animation_time_ms);
        self.hr_precision_legacy = eff.output.precision_legacy;
        // Mode, V3 activation, whole-notch and quantum rules were already
        // normalised once by `EffectiveConfig::resolve`; the engine only
        // matches the resolved `engine_mode`/`output`.
        let q = eff.quantum.max(1);

        let phys_pending = self.phys.as_ref().is_some_and(|p| {
            !p.done || self.emitted != p.base + p.sign as i64 * p.final_magnitude()
        });
        let phys_dir = self
            .phys
            .as_ref()
            .map(|p| if p.sign >= 0.0 { 1 } else { -1 })
            .unwrap_or(0);
        // A `PhysState` with nothing left to emit (done and already at its
        // final output, e.g. an event whose target rounded to zero) is inert.
        // Drop it before the reversal/retarget logic so a same-tick follow-up
        // event starts a fresh batch with its own direction instead of
        // retargeting the stale state and inheriting its `sign` (audit r2 C1).
        if self.phys.is_some() && !phys_pending {
            self.phys = None;
            self.final_target = self.emitted;
        }
        let seg_active = self.segments.iter().any(|s| s.progress() < 1.0);
        // A ring/instant batch can be "finished" (every segment at p == 1, or
        // instant) while it still owes travel: a speed-cap drain, a short-T
        // tail beyond the ±480 step clamp, a whole-notch/short-legacy segment
        // that is complete at creation, or an instant batch spanning steps.
        // That pending travel is still the old batch direction, so it must
        // count as active; otherwise an opposite-direction event (or the
        // coast brake) is ignored and the event is appended to the old batch
        // and emitted in the old direction.
        let ring_pending = !self.segments.is_empty() && self.final_target != self.emitted;
        let has_active = seg_active || phys_pending || ring_pending;
        let active_dir = if phys_pending {
            phys_dir
        } else if let Some(seg) = self.segments.iter().rev().find(|s| s.progress() < 1.0) {
            if seg.sign >= 0.0 {
                1
            } else {
                -1
            }
        } else if ring_pending {
            // No in-flight segment left: the un-emitted travel's sign is the
            // batch direction.
            if self.final_target >= self.emitted {
                1
            } else {
                -1
            }
        } else {
            0
        };
        let gap_prev = self
            .accel
            .last_event_ms
            .map(|prev| at - prev)
            .unwrap_or(f64::INFINITY);

        // Opposite direction while travel is pending: cancel the remainder.
        if has_active && active_dir != 0 && active_dir != dir {
            if eff.coast_brake_on_reversal && gap_prev >= COAST_BRAKE_GAP_MS {
                self.reset_batch();
                self.accel.reset_burst();
                self.accel.last_event_ms = Some(at);
                self.accel.last_dir = dir;
                return;
            }
            self.reset_batch();
        } else if !self.segments.is_empty() && !has_active {
            // A fully finished batch (possibly still draining a speed cap).
            if self.emitted == self.final_target {
                self.reset_batch();
            }
        }

        // No quantum "settle" reset here: a ring batch that still owes travel
        // (`ring_pending`) or has an in-flight segment is kept open and its
        // pending travel is preserved even when the follow-up event resolves
        // to a different output quantum (e.g. instant batches force q=1 for
        // their segments while the routed event carries q=12/120, or a
        // profile switch changes q while a cap drain is running). The open
        // batch keeps its own `self.quantum` for flush/cap accounting and the
        // new segment is quantized with the event's local quantum. Dropping
        // the batch here used to discard all pending travel (audit F2).
        // A completed batch with nothing left to emit (segments non-empty,
        // no in-flight segment, `emitted == final_target`) was already reset
        // by the `else if` branch above.

        // Pending target magnitude *after* any reversal reset above (audit r2
        // C3): a reversing event cancels the old backlog before its own travel
        // is bounded, so the remaining pending of the cancelled batch must not
        // shrink the new event's contribution. Also used by the high-res
        // overflow guard below; the oracle resets the axis when queued target
        // travel would exceed 14400 units in Physics/Adaptive or 115200 in
        // legacy/cadence modes.
        let pending_before = (self.final_target - self.emitted).abs();

        // --- acceleration estimate -----------------------------------------
        let physics_like = eff.output.physics_like;
        let reversal_pending = has_active && active_dir != 0 && active_dir != dir;
        let acc = &mut self.accel;
        let direction_changed = acc.last_dir != 0 && acc.last_dir != dir;
        if physics_like {
            if reversal_pending || gap_prev > 500.0 || !gap_prev.is_finite() {
                acc.reset_burst();
            } else if direction_changed {
                // A reversal after the old motion settled continues the f59
                // budget estimator (only the acceleration bursts reset), which
                // gives the measured t0 = 0.55R/V for the new motion.
                acc.reset_flick();
            }
        }
        // Legacy acceleration (measured on the real Engine V3):
        //  * the event counter is global and is not reset by a direction
        //    change or a long pause (the 3rd and later events of the session
        //    may accelerate);
        //  * the velocity state is zeroed (and the current event gets no
        //    acceleration) on a direction change or when the gap since the
        //    previous event exceeds 499 ms;
        //  * otherwise event 3+ updates v = min(mv, 0.3*1000/gap +
        //    0.7*v_prev*exp(-0.693*gap/200)).
        // `reset_burst` is still invoked by the coast-brake early return and
        // by engine reset.
        // Whole-notch compatibility output must preserve the input notch
        // count: no acceleration amplification and no per-event rounding of
        // accelerated distances (3 rolling notches stay 3 notches, not 4-5
        // whole steps). That config-level rule is `output.skip_legacy_accel`.
        let legacy_skip_accel = direction_changed
            || reversal_pending
            || !gap_prev.is_finite()
            || gap_prev > 499.0
            || eff.output.skip_legacy_accel;
        let gap = if gap_prev.is_finite() && gap_prev > 0.0 {
            gap_prev.clamp(8.0, 500.0)
        } else {
            0.0
        };
        if gap > 0.0 {
            acc.ewma_interval_ms = Some(match acc.ewma_interval_ms {
                Some(prev) => (prev * 0.62 + gap * 0.38).clamp(8.0, 500.0),
                None => gap,
            });
        }
        acc.burst_events = acc.burst_events.saturating_add(1);
        acc.last_event_ms = Some(at);
        acc.last_dir = dir;

        let mut physics_chosen = choose_physics(eff, p.source, acc);
        let step_px = eff.step_size_px.clamp(10.0, 500.0);
        let am = eff.acceleration_max.clamp(1.0, 20.0);
        let max_velocity = if eff.max_velocity.is_finite() && eff.max_velocity > 0.0 {
            eff.max_velocity.clamp(5.0, 50.0)
        } else {
            20.0
        };

        // High-res soft-knee velocity estimator. The WASM high-res path
        // (input kind 1) updates axis+432 only for consecutive same-direction
        // high-res events 1..499 ms apart; a sign change or a gap > 499 ms
        // zeros it. Non-high-res events leave normal mode (soft factor 1).
        let mut hr_vel_for_event = 0.0_f64;
        if p.source == InputSource::HighResWheel {
            let prev_dir = acc.hr_last_dir;
            if let Some(last_at) = acc.hr_last_at {
                if acc.hr_mode && prev_dir == dir && at >= last_at {
                    let elapsed = at - last_at;
                    if elapsed > 499.0 {
                        acc.hr_vel = 0.0;
                    } else if elapsed > 0.0 {
                        let elapsed_s = elapsed * 0.001;
                        let rate = 0.3 * (p.delta.abs() / WHEEL_DETENT * step_px) / elapsed_s;
                        // Oracle decays with the gap in milliseconds over 200.
                        let decay = (-0.693 * elapsed / 200.0).exp();
                        let velocity = rate + 0.7 * acc.hr_vel * decay;
                        // Extreme API inputs (e.g. a subnormal positive gap
                        // with a clamped i32::MAX delta) can overflow `rate`
                        // to +∞; an infinite velocity makes the soft-knee
                        // factor `v / (v + 800)` NaN, which would then bypass
                        // the ordered pending-target comparison below and
                        // leave `has_pending()` stuck forever. Treat a
                        // non-finite estimate as "no velocity"; finite
                        // estimates (all platform/oracle inputs) are
                        // bit-identical.
                        acc.hr_vel = if velocity.is_finite() { velocity } else { 0.0 };
                    }
                    // elapsed == 0 keeps the previous estimate (oracle skips).
                } else {
                    acc.hr_vel = 0.0;
                }
            } else {
                acc.hr_vel = 0.0;
            }
            acc.hr_mode = true;
            acc.hr_last_at = Some(at);
            acc.hr_last_dir = dir;
            hr_vel_for_event = acc.hr_vel;
            // The high-res path never arms/applies flick momentum.
            acc.reset_flick();
        } else {
            acc.hr_mode = false;
            acc.hr_last_at = None;
            acc.hr_last_dir = 0;
            acc.hr_vel = 0.0;
        }
        if p.source == InputSource::HighResWheel {
            self.hr_active = true;
            self.hr_grace_ms = eff.high_res_grab_grace_ms.max(0.0);
            // Timer restarts on every high-res event; the current step adds dt.
            self.hr_grace_elapsed_ms = 0.0;
        } else {
            self.hr_active = false;
            self.hr_grace_elapsed_ms = 0.0;
        }

        let mut distance = step_px * p.delta.abs() / WHEEL_DETENT;
        let mut phys_b = 0.0_f64;
        let mut est_elapsed = 0.0_f64;
        let mut d_base = distance;
        if physics_like {
            // Exact f59 budget estimator + offset acceleration factor measured
            // from the real Engine V3 (target model 8.2 / R1):
            //   x = clamp((b - min(0.2*mv,4)) / (mv - min(0.2*mv,4)), 0, 1)
            //   D = rawD * (1 + x^2 * (clamp(am,1,20) - 1))
            let (b, elapsed) = acc.estimate_event(at, p.delta, 0, max_velocity);
            phys_b = b;
            est_elapsed = elapsed;
            let off = (0.2 * max_velocity).min(4.0);
            let denom = (max_velocity - off).max(1e-9);
            let x = ((b - off) / denom).clamp(0.0, 1.0);
            distance *= 1.0 + x * x * (am - 1.0);
            d_base = distance;
            // Flick momentum (R3): arm on an accelerating same-direction
            // 4-event burst: extra = min(0.25 * D_burst, 360), gated by
            // animation time. The extra is applied later, when the event burst
            // has been quiet for >= 100 ms (see `step_phys`), and is retracted
            // if a late 5th event breaks the burst.
            if eff.output.flick_momentum && p.source != InputSource::HighResWheel {
                let base_d = distance;
                if gap_prev.is_finite() && gap_prev < 500.0 {
                    acc.flick_count += 1;
                    acc.flick_burst_d += base_d;
                } else {
                    acc.flick_count = 1;
                    acc.flick_burst_d = base_d;
                    acc.flick_armed = false;
                    acc.flick_applied = false;
                    acc.flick_extra = 0.0;
                }
                acc.flick_last_at = at;
                let gate = ((anim_ms - 116.0) / 15.0).clamp(0.0, 1.0);
                let prev_gap = acc.flick_last_gap;
                acc.flick_last_gap = gap_prev;
                let burst_extra = (0.25 * acc.flick_burst_d).min(360.0) * gate;
                if !acc.flick_applied {
                    if acc.flick_armed {
                        if gap_prev <= 16.0 {
                            acc.flick_extra = burst_extra;
                        } else {
                            acc.flick_armed = false;
                            acc.flick_extra = 0.0;
                        }
                    } else if acc.flick_count == 4
                        && gap_prev <= 30.0
                        && prev_gap <= 40.0
                        && gate > 0.0
                    {
                        acc.flick_armed = true;
                        acc.flick_extra = burst_extra;
                    }
                }
            }
        } else {
            // Legacy acceleration: the first two events of the session are
            // never accelerated; from the third event onwards use the measured
            // velocity recurrence, unless this event reverses direction or
            // follows a pause longer than 499 ms (which zero the velocity and
            // leave the target unaccelerated).
            if legacy_skip_accel || acc.burst_events <= 2 {
                acc.velocity = 0.0;
                acc.extra = 0.0;
            } else {
                // The oracle decays the legacy velocity state by
                // exp(-0.693*dt/200) on every step; the event itself then
                // adds 0.7 * (already decayed) velocity without a second
                // gap-based decay. Only the rate term uses the event gap.
                let rate = 0.3 * (1000.0 / gap.max(1.0));
                let v = (rate + 0.7 * acc.velocity).min(max_velocity);
                acc.velocity = v;
                let factor = (v / max_velocity).clamp(0.0, 1.0);
                acc.extra = (am - 1.0) * factor * factor;
            }
            distance *= 1.0 + acc.extra.max(0.0);
        }
        distance *= eff.speed_scale.max(0.0);
        // High-resolution soft-knee boost, measured from the patched-WASM
        // high-res path (input kind 1, axis+432 velocity estimator):
        //   factor = 1 + min(boost, 4) * v / (v + 800)
        // applied after the acceleration factor and before screen-span scaling.
        if p.source == InputSource::HighResWheel && eff.high_res_soft_knee_boost > 0.0 {
            // Keep min().max() rather than clamp(): the engine's float
            // semantics for non-finite/odd inputs are oracle-pinned.
            #[allow(clippy::manual_clamp)]
            let boost = eff.high_res_soft_knee_boost.min(4.0).max(0.0);
            distance *= 1.0 + boost * hr_vel_for_event / (hr_vel_for_event + 800.0);
        }
        if eff.screen_span_scale && eff.screen_span_factor != 1.0 {
            distance *= eff.screen_span_factor;
        }
        // Whole-notch output rounds each event's target to complete 120-unit
        // notches. Do this *before* the pending-limit clamp so the clamp bounds
        // the actual queued target (rounding after the clamp could round a
        // clamped remainder back up past the pending limit). A zero target
        // stays zero and the clamped value is floored back onto the notch grid
        // below; an event that loses its notch is ignored rather than opening
        // a zero-travel batch.
        let whole_notch_rounding = eff.output.whole_notch && !eff.instant;
        if whole_notch_rounding && distance > 0.0 {
            let qf = q as f64;
            distance = ((distance / qf).round().max(1.0)) * qf;
        }

        // High-res overflow guard (f5 l44 check around target accumulation):
        // if pending + this event's target would exceed 14400 units in
        // Physics/Adaptive (115200 in legacy/cadence), the event handler
        // resets the whole axis state and drops the event. Measured at
        // physics roll12x50 boost4: event 7 at 300 ms resets; boost 3.5
        // (projected 14368) does not.
        let physics_pending_limit =
            matches!(eff.engine_mode, EngineMode::Physics | EngineMode::Adaptive);
        let base_pending_limit: f64 = if physics_pending_limit {
            14400.0
        } else {
            115200.0
        };
        // With `max_speed_px_s` active the queued target drains at `cap` px/s,
        // so `pending` units are `pending / cap` seconds of output after the
        // user stops. Bound that time as well as the unit count
        // (`pending_limit <= cap * MAX_CAP_TAIL_*_S`); the constants are
        // oracle-pinned (see their docs), and the recorded physics/ring cap
        // vectors remain below the resulting limit. Without a cap the
        // original 14400 / 115200 unit bounds are unchanged.
        // Bound the queued target by the cap that will actually drain it: a
        // running Physics batch keeps the cap it was created with (`phys.cap`),
        // a ring batch keeps `self.max_speed_cap`, and a fresh batch uses this
        // event's cap. Bounding with a newer event's (larger) cap while an
        // older batch drains at its own slower cap could queue up to
        // `new_cap * tail_s` units whose drain takes far longer than `tail_s`
        // (e.g. a 1000 px/s batch accepting a 4000 px/s event -> 115 200 units
        // = 115 s at 1000 px/s; audit r2 C3/C5 mixed-cap follow-up).
        let drain_cap = if let Some(ph) = self.phys.as_ref() {
            ph.cap
        } else if !self.segments.is_empty() {
            self.max_speed_cap
        } else {
            effective_speed_cap(eff.max_speed_px_s)
        };
        let pending_limit = match drain_cap {
            Some(cap) => {
                let tail_s = if physics_pending_limit {
                    MAX_CAP_TAIL_PHYSICS_S
                } else {
                    MAX_CAP_TAIL_RING_S
                };
                base_pending_limit.min(cap * tail_s)
            }
            None => base_pending_limit,
        };
        // Treat a non-finite distance as over the limit as well: NaN fails
        // every ordered comparison, so `pending + NaN > limit` would be false
        // and the bound would be bypassed (non-finite `target` makes
        // `final_magnitude` 0 while `phys`/segments never finish, leaving
        // `has_pending()` stuck). With `on_wheel` clamping finite deltas and
        // sanitising the acceleration estimate this is defensive only.
        let over_limit = |distance: f64| {
            !distance.is_finite() || pending_before as f64 + distance > pending_limit
        };
        // The oracle-pinned high-res overflow guard compares against the unit
        // bound only (14400 / 115200), independent of the cap-derived time
        // bound (audit r2 C5). When a speed cap is active, queued travel past
        // `cap * tail_s` is clamped below exactly like Wheel/Touchpad input so
        // a high-res stream keeps its queued travel instead of resetting the
        // whole axis and dropping it.
        let base_over_limit = |distance: f64| {
            !distance.is_finite() || pending_before as f64 + distance > base_pending_limit
        };
        if p.source == InputSource::HighResWheel && pending_before > 0 && base_over_limit(distance)
        {
            // Oracle-pinned WASM behaviour: a rolling high-res stream whose
            // queued target would pass the limit resets the axis and drops
            // the event.
            *self = AxisState::default();
            return;
        }
        if over_limit(distance) {
            // Bound the queued target for every other case too (a first
            // high-res event, and Wheel/Adaptive rolling which the WASM guard
            // did not cover). Extreme but sanitized settings (step 500,
            // acceleration 20, quick x10, device x5, screen span 1.35) could
            // otherwise queue millions of units: output ends within seconds
            // while `has_pending()` stays true for many minutes, keeping the
            // pacer (DwmFlush) running. Clamp this event's contribution so
            // pending never passes the limit; the event is still applied.
            let available = (pending_limit - pending_before as f64).max(0.0);
            distance = if distance.is_finite() {
                distance.clamp(0.0, available)
            } else {
                available
            };
            if whole_notch_rounding {
                let qf = q as f64;
                distance = (distance / qf).floor().max(0.0) * qf;
            }
            if !d_base.is_finite() || d_base > distance {
                d_base = distance;
            }
        }

        // Full Physics engine mode (and Adaptive once promoted): drive the
        // exact retargeted state machine (ramp -> exponential -> linear ->
        // snap) instead of additive segments.
        let adaptive_mode = eff.engine_mode == EngineMode::Adaptive && !eff.instant;
        let use_phys =
            matches!(eff.engine_mode, EngineMode::Physics | EngineMode::Adaptive) && !eff.instant;
        if use_phys {
            // Final per-event target after every factor (acceleration,
            // speed/precision/zoom/device scale, high-res soft knee,
            // screen-span). `extra` is signed: reductions (<1) must be kept,
            // not clamped away, or Alt precision / low device speed / small
            // monitor scaling silently do nothing in Physics mode.
            let target_distance = distance;
            let extra = target_distance - d_base;
            let gap_ms = if est_elapsed.is_finite() {
                est_elapsed.max(0.0)
            } else {
                0.0
            };
            let anim = anim_ms;
            if let Some(ph) = self.phys.as_mut() {
                // Use the velocity at the last completed step as `v_old`, not
                // the in-progress profile velocity. Events arriving before the
                // next tick then coalesce like the WASM (a cold first frame
                // has no completed step, so `v_old = 0` and the ramp is
                // constant at V from the combined target).
                let v_old = ph.v_at_step;
                ph.retarget(d_base, extra, v_old, gap_ms, phys_b, anim);
                ph.q = q;
                // A mid-batch quantum change must never round the batch's
                // final target below what was already emitted (audit r2 C2):
                // otherwise `emitted` can never equal `final_signed`,
                // `done_now` stays false and `has_pending()` sticks forever.
                // Round the committed target up to the next quantum multiple
                // when the new quantization would drop below `emitted`.
                let emitted_abs =
                    ((self.emitted - ph.base) as f64 * ph.sign).round().max(0.0) as i64;
                if ph.final_magnitude() < emitted_abs {
                    let qf = q as f64;
                    let needed = qf * (emitted_abs as f64 / qf).ceil();
                    ph.target = ph.target.max(needed);
                }
                self.final_target = ph.base + ph.sign as i64 * ph.final_magnitude();
                self.quantum = q;
                return;
            }
            let mut defer_to_ring = false;
            if adaptive_mode {
                // Adaptive runs Pulse until a follow-up event arrives within
                // 100 ms; then the remaining target and the new target are
                // handed to the Physics integrator. High-resolution input
                // starts in Physics immediately when no Pulse batch is active
                // (the WASM high-res path has no adaptive Pulse phase); when a
                // Pulse batch IS active it follows the same hand-off rule so
                // the pending Pulse target is preserved.
                let pulse_raw: f64 = self
                    .segments
                    .iter()
                    .map(|seg| {
                        let pr = seg.progress();
                        if pr >= 1.0 {
                            seg.distance
                        } else {
                            seg.raw_target(pr, q as f64)
                        }
                    })
                    .sum();
                let dir_same = self
                    .segments
                    .iter()
                    .rev()
                    .find(|s| s.progress() < 1.0)
                    .map(|s| if s.sign >= 0.0 { 1 } else { -1 })
                    .unwrap_or(dir)
                    == dir;
                let pulse_active = self.segments.iter().any(|s| s.progress() < 1.0);
                if pulse_active && dir_same && gap_prev.is_finite() && gap_prev <= 100.0 {
                    let d_total = target_distance;
                    let total_target = self.batch_magnitude + d_total;
                    let remaining = (total_target - pulse_raw).max(0.0);
                    let base = self.base;
                    let cap = effective_speed_cap(eff.max_speed_px_s);
                    let ph = PhysState::from_handoff(
                        total_target,
                        remaining,
                        d_base,
                        gap_ms,
                        phys_b,
                        base,
                        dirf,
                        q,
                        cap,
                        anim,
                    );
                    self.batch_sign = dirf;
                    self.quantum = q;
                    self.batch_physics = true;
                    self.batch_magnitude = total_target;
                    self.max_speed_cap = cap;
                    self.segments.clear();
                    self.final_target = base + dirf as i64 * ph.final_magnitude();
                    self.phys = Some(ph);
                    return;
                }
                // Not promoted: fall through to a Pulse segment with the exact
                // V3 target distance. The WASM only enters Physics from
                // Adaptive on an in-flight Pulse->Physics hand-off (or on
                // high-resolution input), never by appending a physics segment
                // to a live Pulse batch (mixing them dropped the Pulse target
                // and produced a ~100 px backward jump when the second notch
                // landed 101-104 ms after the first).
                if p.source != InputSource::HighResWheel {
                    physics_chosen = false;
                    defer_to_ring = true;
                }
            }
            if !defer_to_ring {
                let base = self.emitted;
                let cap = effective_speed_cap(eff.max_speed_px_s);
                // A ring batch may still hold un-emitted travel (Ring ->
                // Physics, or Adaptive HighRes following a Pulse batch without
                // a qualifying hand-off). Carry that remainder into the
                // Physics target instead of clearing `segments` and silently
                // dropping the pending travel.
                let ring_total = if self.segments.is_empty() {
                    0.0
                } else {
                    ((self.final_target - self.base) as f64 * dirf).max(0.0)
                };
                let ring_remaining = if self.segments.is_empty() {
                    0.0
                } else {
                    ((self.final_target - base) as f64 * dirf).max(0.0)
                };
                let total_target = ring_total + target_distance;
                let (batch_base, ph) = if ring_total > 0.0 {
                    (
                        self.base,
                        PhysState::from_handoff(
                            total_target,
                            ring_remaining + target_distance,
                            d_base,
                            gap_ms,
                            phys_b,
                            self.base,
                            dirf,
                            q,
                            cap,
                            anim,
                        ),
                    )
                } else {
                    (
                        base,
                        PhysState::new_batch(
                            target_distance,
                            0.0,
                            gap_ms,
                            phys_b,
                            base,
                            dirf,
                            q,
                            cap,
                            anim,
                        ),
                    )
                };
                self.base = batch_base;
                self.batch_sign = dirf;
                self.quantum = q;
                self.batch_physics = true;
                self.batch_magnitude = total_target;
                self.max_speed_cap = cap;
                self.segments.clear();
                self.legacy_residual = 0.0;
                self.final_target = batch_base + dirf as i64 * ph.final_magnitude();
                self.phys = Some(ph);
                return;
            }
        }

        // A Physics/Adaptive batch may still be in flight when the effective
        // mode switches to a ring mode (per-app profile change, or OS
        // reduce-motion flipping `instant`). `step` dispatches to `step_phys`
        // while `phys` is set, so leaving both alive let physics overwrite the
        // ring target and retract its output. Fold the pending physics
        // remainder into the ring batch instead (opposite-direction events
        // were already reset above).
        let phys_carry: i64 = if self.phys.take().is_some() {
            self.final_target - self.emitted
        } else {
            0
        };
        let phys_carry_mag = (phys_carry as f64 * dirf).max(0.0);

        // Ring path: legacy/Pulse/whole-notch (and instant batches of any
        // mode) use additive eased segments. There is no physics-as-segment
        // model: non-instant Physics/Adaptive always live in `self.phys`, and
        // instant batches only need the segment path to emit the full target
        // immediately.
        let duration_ms = anim_ms;

        let instant = eff.instant;
        let quantum = if instant { 1 } else { q };
        // Legacy/V3 quantisation is applied to the cumulative target instead of
        // per event so fractional physics/acceleration distances round only at
        // flush time. Whole-notch distances were rounded before the
        // pending-limit clamp above.
        if distance <= 0.0 && phys_carry == 0 {
            // The pending-limit clamp (or whole-notch notch floor) reduced
            // this event's contribution to zero: ignore it instead of pushing
            // a zero-travel segment (which would keep the pacer active and
            // make the coast brake treat a phantom batch as active).
            return;
        }

        let batch_empty = self.segments.is_empty();
        // A legacy detent whose whole target equals one quantum (e.g. a -10
        // delta with q=12 -> D=12) completes on its first step.
        let short_legacy = !physics_chosen && quantum > 1 && distance <= quantum as f64;
        // The ring's first segment carries `D - q` remaining (the baseline q
        // sits in the residual); follow-up segments carry the full D.
        let legacy_rem_init = if physics_chosen {
            0.0
        } else if batch_empty {
            (distance - quantum as f64).max(0.0)
        } else {
            distance
        };
        let seg = Segment {
            elapsed_ms: if short_legacy { duration_ms } else { 0.0 },
            duration_ms: if instant { 0.0 } else { duration_ms },
            legacy_rem: legacy_rem_init,
            legacy_e_prev: 0.0,
            distance,
            sign: dirf,
            easing: if adaptive_mode && !physics_chosen {
                EasingMode::Pulse
            } else {
                eff.easing_mode
            },
            tail: eff.tail_to_head_ratio,
            animation_easing: if adaptive_mode && !physics_chosen {
                true
            } else {
                eff.animation_easing
            },
            instant,
        };

        if batch_empty {
            self.base = self.emitted;
            self.batch_sign = dirf;
            self.quantum = quantum;
            self.batch_magnitude = phys_carry_mag;
            self.batch_physics = physics_chosen;
            self.batch_high_res = p.source == InputSource::HighResWheel;
            self.max_speed_cap = effective_speed_cap(eff.max_speed_px_s);
            self.cap_carry = 0.0;
            self.legacy_residual = if physics_chosen {
                0.0
            } else {
                dirf * quantum as f64 + phys_carry as f64
            };
            self.segments.clear();
        } else {
            if p.source == InputSource::HighResWheel {
                self.batch_high_res = true;
            }
            if phys_carry != 0 {
                // Defensive: carries only originate from a physics batch, where
                // the ring is empty; never drop travel if that ever changes.
                self.batch_magnitude += phys_carry_mag;
                self.legacy_residual += phys_carry as f64;
            }
        }
        self.batch_magnitude += seg.distance;
        self.segments.push(seg);

        self.final_target = self.base + self.batch_sign as i64 * self.flush_magnitude();
        // A sub-quantum event can leave flush_magnitude() == 0: no travel was
        // ever emitted (base == emitted) and none is queued (final_target ==
        // emitted). Drop the batch immediately rather than keeping a
        // zero-output active segment alive for the full animation duration
        // (which kept `has_pending()`/pacer active and let the coast brake
        // treat the phantom direction as active and drop a real reversal).
        if self.final_target == self.emitted && self.base == self.emitted && self.phys.is_none() {
            self.reset_batch();
        }
    }

    fn flush_magnitude(&self) -> i64 {
        let q = self.quantum.max(1) as f64;
        // Round-half-down to the output quantum: q * ceil(sum/q - 0.5).
        // Verified against the real engine (14.4 -> 14, 28.8 -> 29, 7023.72
        // -> 7024 in Fine mode and 7020 in 12-unit mode).
        let units = (self.batch_magnitude / q - 0.5).ceil().max(0.0);
        (units * q) as i64
    }

    /// Bound ring-mode segment growth during long uninterrupted rolling bursts
    /// by folding the leading run of finished, inert segments into one
    /// synthetic done-segment (see [`Segment::is_inert_finished`]).
    ///
    /// Equivalence with the unpruned list:
    /// * Delta loop: inert segments contribute `±0.0` every later step, which
    ///   leaves the left-to-right `legacy_delta` sum bit-identical.
    /// * `all_finished` / `any_instant`: the synthetic segment reports `p == 1.0`
    ///   and carries the OR of the folded segments' `instant` flag.
    /// * Adaptive Pulse->Physics handoff `pulse_raw`: finished segments
    ///   contribute `seg.distance` (and instant ones `distance` too). Folding
    ///   only a *prefix*, in list order, and keeping the accumulator first
    ///   preserves the exact left-to-right `f64` summation order; the extra
    ///   `0.0 + total` from `Iterator::sum` is an identity for non-negative
    ///   finite distances and NaN/inf propagate unchanged.
    /// * Batch-open semantics: compaction keeps one segment in place, so the
    ///   list is never emptied while the batch is open. A completed batch that
    ///   is still draining under `max_speed_px_s` keeps its placeholder until
    ///   `reset_batch` — the cap drain path (`all_finished`, geometric chunk,
    ///   `batch_magnitude`) and `has_pending()`/`final_target` accounting are
    ///   untouched.
    ///
    /// Only a prefix of length >= 2 is compacted: a single leading finished
    /// segment is already bounded, and finished segments that sit behind an
    /// in-flight segment are left in place so their handoff distance stays in
    /// insertion order until the prefix reaches them.
    fn compact_finished_segments(&mut self) {
        let prefix = self
            .segments
            .iter()
            .take_while(|seg| seg.is_inert_finished())
            .count();
        if prefix < 2 {
            return;
        }
        let mut distance = 0.0;
        let mut instant = false;
        let mut sign = 0.0;
        for seg in &self.segments[..prefix] {
            distance += seg.distance;
            instant |= seg.instant;
            sign = seg.sign;
        }
        self.segments[0] = Segment {
            elapsed_ms: 1.0,
            duration_ms: 1.0,
            legacy_rem: 0.0,
            legacy_e_prev: 0.0,
            distance,
            sign,
            easing: EasingMode::Linear,
            tail: 0.0,
            animation_easing: false,
            instant,
        };
        self.segments.drain(1..prefix);
    }

    /// Drop all pending motion and batch bookkeeping, leaving the axis idle at
    /// the emitted position. Used for opposite-direction cancellation, the
    /// coast brake and completed-batch cleanup (the state invariant).
    fn reset_batch(&mut self) {
        self.phys = None;
        self.segments.clear();
        self.legacy_residual = 0.0;
        self.base = self.emitted;
        self.batch_sign = 0.0;
        self.batch_magnitude = 0.0;
        self.batch_physics = false;
        self.batch_high_res = false;
        self.final_target = self.emitted;
        self.quantum = 1;
        self.cap_carry = 0.0;
    }

    fn step(&mut self, now: f64, dt_ms: f64) -> Option<i32> {
        // Legacy velocity estimate decays with the frame clock (oracle
        // axis+168), not just at event boundaries.
        if self.accel.velocity != 0.0 && dt_ms > 0.0 {
            self.accel.velocity *= (-0.693 * dt_ms / 200.0).exp();
        }
        // High-res stop grace (axis+448 / axis+477): once the user has been
        // quiet for longer than grace_ms while high-res motion is still
        // pending, replace a long queued tail (>300 units) with a dedicated
        // fast drain of exactly 300 units in the remaining direction.
        // Measured from the WASM high-res path (`f3` + `f52`); see
        // docs/evidence/oracle-vector-report.md and docs/research/engine-v3.md §8.5.
        let pending_now = if self.phys.is_some() || !self.segments.is_empty() {
            (self.final_target - self.emitted).abs()
        } else {
            0
        };
        if self.hr_active && pending_now > 0 && self.hr_grace_ms > 0.0 {
            self.hr_grace_elapsed_ms += dt_ms;
            if self.hr_grace_elapsed_ms > self.hr_grace_ms && pending_now as f64 > GRACE_TAIL_UNITS
            {
                let dir: i8 = if self.final_target >= self.emitted {
                    1
                } else {
                    -1
                };
                let physics_drain = self.phys.is_some() || self.batch_physics;
                if physics_drain {
                    // Physics/adaptive drain (f3 B97): f42(axis+40, 100)
                    // returns |axis+232| when a physics target is pending,
                    // which equals our current physics velocity `ph.v`.
                    if let Some(old) = self.phys.take() {
                        let v0 = old.v.abs();
                        let carry = old.cap_carry;
                        let q = self.quantum.max(1);
                        let mut ph = PhysState::from_grace_drain(
                            GRACE_TAIL_UNITS,
                            v0,
                            self.emitted,
                            dir as f64,
                            q,
                            self.max_speed_cap,
                        );
                        // The oracle's rate-budget accumulator (+456) is not
                        // cleared by the f3/B97 drain transition; the 8,8,9
                        // cap phase continues across the grace trigger.
                        ph.cap_carry = carry;
                        self.segments.clear();
                        self.base = self.emitted;
                        self.batch_sign = dir as f64;
                        self.quantum = q;
                        self.batch_magnitude = GRACE_TAIL_UNITS;
                        self.batch_physics = true;
                        self.final_target = self.base + dir as i64 * ph.final_magnitude();
                        self.phys = Some(ph);
                    }
                } else {
                    // Legacy/cadence drain: clear the ring and enqueue a fresh
                    // ExponentialOut T=100ms/tail=5 segment of 300 units with
                    // rem=300 (not D-q) and residual=0, matching f52's ring
                    // entry (+0=3, +8=7, +40=100, +24=-300).
                    self.segments.clear();
                    self.phys = None;
                    self.base = self.emitted;
                    self.batch_sign = dir as f64;
                    self.quantum = self.quantum.max(1);
                    self.batch_magnitude = GRACE_TAIL_UNITS;
                    self.batch_physics = false;
                    // The oracle does not clear the max-speed rate accumulator
                    // across the f52 grace reset; keep cap_carry so the
                    // 8,8,9 budget phase continues.
                    // f52 clears the ring but keeps the old quantizer carry
                    // for coarser quanta (verified with q=12: residual
                    // -4.3015 gives -132,-72,-48,-12,-24,0,0,-12,...). In
                    // Fine mode the oracle's drain starts from a clean carry;
                    // our aggregate carry may also contain cap-clamp debt, so
                    // discard it for q=1 and bound it for larger quanta.
                    let qf = self.quantum as f64;
                    if self.quantum <= 1 || !self.hr_precision_legacy {
                        // Fine always starts clean; explicit Twelve precision
                        // also resets the carry (verified rows
                        // -132,-72,-36,-24,-12,-12,...).
                        self.legacy_residual = 0.0;
                    } else {
                        // Default (legacy) precision keeps the old signed
                        // carry for coarse quanta (verified q=12 sequence
                        // -132,-72,-48,-12,-24,0,0,-12,...).
                        self.legacy_residual = self.legacy_residual.clamp(-qf, qf);
                    }
                    self.segments.push(Segment {
                        elapsed_ms: 0.0,
                        duration_ms: 100.0,
                        legacy_rem: GRACE_TAIL_UNITS,
                        legacy_e_prev: 0.0,
                        distance: GRACE_TAIL_UNITS,
                        sign: dir as f64,
                        easing: EasingMode::ExponentialOut,
                        tail: 5.0,
                        animation_easing: true,
                        instant: false,
                    });
                    self.final_target = self.base + dir as i64 * self.flush_magnitude();
                }
            }
        }
        if self.phys.is_some() {
            return self.step_phys(now, dt_ms);
        }
        if self.segments.is_empty() {
            if self.emitted != self.final_target {
                let remaining = self.final_target - self.emitted;
                let max_out = MAX_STEP_OUTPUT as i64;
                let out = remaining.clamp(-max_out, max_out) as i32;
                self.emitted += out as i64;
                return if out != 0 { Some(out) } else { None };
            }
            return None;
        }
        let q = self.quantum.max(1) as f64;
        let mut all_finished = true;
        let mut any_instant = false;
        let mut legacy_delta = 0.0f64;
        // Advance the accumulated per-segment clock by this step's dt (the
        // oracle tracks elapsed time in +176 via repeated addition).
        for seg in &mut self.segments {
            if !seg.instant {
                seg.elapsed_ms += dt_ms;
            }
        }
        for seg in &mut self.segments {
            if seg.instant {
                any_instant = true;
                continue;
            }
            let p = (seg.elapsed_ms / seg.duration_ms).clamp(0.0, 1.0);
            let e_new = ease(seg.easing, p, seg.tail, seg.animation_easing);
            let one_minus_old = 1.0 - seg.legacy_e_prev;
            let delta = if one_minus_old > 1e-12 {
                (e_new - seg.legacy_e_prev) * seg.legacy_rem / one_minus_old
            } else {
                seg.legacy_rem
            };
            seg.legacy_rem -= delta;
            seg.legacy_e_prev = e_new;
            legacy_delta += seg.sign * delta;
            if p < 1.0 {
                all_finished = false;
            }
        }
        // The delta loop has advanced every segment's state; finished inert
        // segments can now be folded away without changing this step's
        // `legacy_delta` / `all_finished` / `any_instant` locals or any future
        // output. Keeps `segments` bounded by the in-flight window instead of
        // the number of events in a long rolling burst.
        self.compact_finished_segments();

        // Non-instant Physics/Adaptive batches are handled by `step_phys`
        // above; the ring path only sees legacy/Pulse/whole-notch segments
        // (plus instant batches, which jump straight to `final_target`).
        let mut target_total = if all_finished || any_instant {
            // A finished batch drains against `final_target`; its residual is
            // unused on this path and must not leak into a follow-up event
            // that extends the batch while it is still draining (reusing it
            // as the carry made the next step target overshoot `final_target`
            // and later snap back with negative rows).
            self.legacy_residual = 0.0;
            self.final_target
        } else {
            let l30 = legacy_delta + self.legacy_residual;
            let n = (l30 / q).trunc() * q;
            // Never let the ring emit past the batch's final target: an
            // oversized carry (grace drain, or a follow-up during a cap
            // drain) would otherwise overshoot and later retract. Clamp in
            // both directions and treat `remaining == 0` as exactly zero:
            // testing `remaining >= 0` let a negative `n` through when nothing
            // was left (audit r2 C4), emitting a quantum past the target that
            // the finish path then retracted (`n=-1` then `+1` for a tiny
            // q=1 batch; `-120` then `+120` for a negative whole-notch grace
            // drain).
            let remaining = self.final_target - self.emitted;
            let n_clamped = if remaining > 0 {
                n.clamp(0.0, remaining as f64)
            } else if remaining < 0 {
                n.clamp(remaining as f64, 0.0)
            } else {
                0.0
            };
            self.legacy_residual = l30 - n_clamped;
            self.emitted + n_clamped as i64
        };
        // Ring-mode max_speed_px_s: per-step rate budget with fractional carry
        // (8,8,9... at 1000 px/s / 120 Hz). While the ring is still running,
        // the budget is the limiter (remaining target desired); once the ring
        // has finished, the un-emitted remainder drains geometrically with a
        // 45 ms time constant, identical to the Physics cap tail.
        if !any_instant {
            if let Some(cap) = self.max_speed_cap {
                if cap > 0.0 {
                    let budget = self.cap_carry + cap * dt_ms / 1000.0;
                    let limit = (budget + 1e-9).floor() as i64;
                    let remaining = self.final_target - self.emitted;
                    let desired = if all_finished {
                        let q = self.quantum.max(1) as f64;
                        // Raw remainder from the unrounded batch target
                        // (axis+248 = -(batch_magnitude - |emitted-base|)).
                        let emitted_abs =
                            ((self.emitted - self.base) as f64 * self.batch_sign).abs();
                        let r = (self.batch_magnitude - emitted_abs).max(0.0);
                        let raw = if r <= 2.0 * q {
                            // Includes r == 0: cap-limited chunks can emit past
                            // the unrounded batch target when rounding up made
                            // `final_target > batch_magnitude`; the quantised
                            // remainder up to `remaining` still has to go out or
                            // the drain stalls with `emitted != final_target`
                            // forever.
                            remaining
                        } else {
                            let k = 1.0 - (-dt_ms / 45.0).exp();
                            let chunk = q * ((r * k / q).floor().max(1.0));
                            let c = chunk.round() as i64;
                            if remaining >= 0 {
                                c
                            } else {
                                -c
                            }
                        };
                        // Never step past the final target in one frame; a
                        // geometric chunk that overshoots the remaining
                        // distance can otherwise leave `emitted` beyond
                        // `final_target` while `r` is already 0.
                        if remaining >= 0 {
                            raw.min(remaining)
                        } else {
                            raw.max(remaining)
                        }
                    } else if self.batch_high_res || self.quantum >= 120 {
                        // Oracle-pinned high-res WASM path and whole-notch
                        // banking keep the rate limiter driven by the
                        // remaining target (see `hr_legacy_cap1000_*` vectors
                        // and the whole-notch whole-notches contract).
                        remaining
                    } else {
                        // Wheel/touchpad Legacy/Pulse cap the natural per-step
                        // eased demand (`target_total - emitted`), not the
                        // whole remaining target: the latter emitted the batch
                        // at cap rate from the first frame instead of following
                        // its easing curve.
                        target_total - self.emitted
                    };
                    // Whole-notch mode keeps capped output on whole 120-unit
                    // boundaries by banking the rate budget until a notch is
                    // affordable; q=1/q=12 spend the budget in single units
                    // exactly like before.
                    let desired_abs = desired.abs();
                    let mag = cap_limited_magnitude(
                        desired_abs,
                        limit,
                        self.quantum,
                        budget,
                        &mut self.cap_carry,
                    );
                    let out = if desired >= 0 { mag } else { -mag };
                    target_total = self.emitted + out;
                }
            }
        }
        // Every ring-path emission is clamped to the WASM ±480 per step.
        let max_out = MAX_STEP_OUTPUT;
        let want = target_total - self.emitted;
        let want_out = if want >= 0 {
            want.min(max_out as i64)
        } else {
            want.max(-(max_out as i64))
        };
        if want_out == 0 {
            // A batch can reach its final target before the segment clock runs
            // out (small distances are emitted on the first step). Clear it so
            // `has_pending()` becomes false.
            if (all_finished || any_instant) && self.emitted == self.final_target {
                self.reset_batch();
            }
            return None;
        }
        // Clamp debt (un-emitted travel beyond the per-step limit) is carried
        // for the next ring step; a finished/instant batch already drains
        // against `final_target`, so adding debt to `legacy_residual` there
        // only corrupted a follow-up extension.
        if !self.batch_physics && want_out != want && !(all_finished || any_instant) {
            self.legacy_residual += (want - want_out) as f64;
        }
        self.emitted += want_out;

        if (all_finished || any_instant) && self.emitted == self.final_target {
            self.reset_batch();
        }
        Some(want_out as i32)
    }

    fn step_phys(&mut self, now: f64, dt_ms: f64) -> Option<i32> {
        let (out, done, base, sign, final_signed) = {
            // Flick momentum: apply the armed extra once the burst has been
            // quiet for >= 100 ms; switch straight to exponential decay with
            // lambda derived from the extended remaining distance.
            if self.accel.flick_armed
                && !self.accel.flick_applied
                && now - self.accel.flick_last_at >= 100.0
            {
                let extra = self.accel.flick_extra;
                if extra > 0.0 {
                    if let Some(p) = self.phys.as_mut() {
                        if !p.done {
                            p.target += extra;
                            p.pos -= extra;
                            let r = (-p.pos).max(1e-6);
                            if p.v > 0.01 {
                                p.lambda = (PhysState::LINEAR_DISTANCE_RATIO * p.v / r).max(1e-6);
                                p.v_star = PhysState::V_STAR_RATIO * p.v;
                                p.lin_a = p.v_star * p.lambda;
                                p.phase = PhysPhase::Exp;
                                p.t_remaining = PhysState::LN_INV_RATIO / p.lambda;
                            }
                        }
                    }
                }
                self.accel.flick_applied = true;
            }
            let p = self.phys.as_mut()?;
            p.integrate(dt_ms);
            let final_mag = p.final_magnitude();
            let base = p.base;
            let sign = p.sign;
            let done = p.done;
            let emitted_abs = ((self.emitted - base) as f64 * sign).round().max(0.0);
            let cap_on = p.cap.map(|c| c > 0.0).unwrap_or(false);
            let q = p.q as f64;
            // Desired magnitude for this step.
            let desired_abs: f64;
            if done && cap_on {
                // Once the natural motion has reached pos = 0, the oracle no
                // longer jumps straight to the final total; the un-emitted
                // remainder drains geometrically (time constant 45 ms), with
                // at least one chunk per step while it is non-zero.
                // The oracle drains from the unrounded target remainder
                // (axis+248, e.g. 26.9522 for target 1649.9522); only the
                // final snap emits the quantized remaining output
                // (final_magnitude - emitted) once the raw remainder is <= 2q.
                let r = (p.target - emitted_abs).max(0.0);
                if r <= 2.0 * q {
                    // Also covers r == 0: when rounding up made
                    // `final_magnitude > target` and the cap-limited chunks
                    // already emitted past the raw target, the last quantum
                    // (`final_mag - emitted`) still has to go out. Returning 0
                    // here stalled the drain forever with `done == true`
                    // (e.g. q=12, target 42.3, final 48, cap 175 px/s).
                    desired_abs = (final_mag as f64 - emitted_abs).max(0.0);
                } else {
                    let k = 1.0 - (-dt_ms / 45.0).exp();
                    desired_abs = q * ((r * k / q).floor().max(1.0));
                }
            } else {
                let natural = if done || p.pos >= 0.0 {
                    final_mag
                } else {
                    p.cumulative_magnitude()
                };
                desired_abs = (natural as f64 - emitted_abs).max(0.0);
            }
            let mut out_abs = desired_abs.floor() as i64;
            if cap_on {
                let cap = p.cap.unwrap();
                // Oracle axis +456: per-step rate budget with fractional carry.
                let budget = p.cap_carry + cap * dt_ms / 1000.0;
                let limit = (budget + 1e-9).floor() as i64;
                // q=120 (PreserveWholeNotches) emits whole 120-unit steps and
                // banks budget until one is affordable; q=1/q=12 mirror the
                // WASM single-unit budget.
                out_abs = cap_limited_magnitude(out_abs, limit, p.q, budget, &mut p.cap_carry);
            }
            // Mirror the WASM's per-step output clamp (±480 units). Physics
            // steps were previously unclamped here, so a 25-50 ms frame hitch
            // at high velocity could inject up to ~1440 units in one frame.
            // The un-emitted remainder stays in `final_target` and is emitted
            // by subsequent steps.
            out_abs = out_abs.min(MAX_STEP_OUTPUT as i64);
            // Never emit past the rounded final magnitude (audit r2 C6): the
            // cap-limited step can exceed the remaining output when `dt` is
            // large; overshooting leaves `done` true with `emitted !=
            // final_signed`, so `done_now` never fires and `has_pending()`
            // would stick forever.
            let remaining_out = (final_mag as f64 - emitted_abs).max(0.0) as i64;
            out_abs = out_abs.min(remaining_out);
            let out = sign as i64 * out_abs;
            let final_signed = base + sign as i64 * final_mag;
            let done_now = done
                && (self.emitted + out == final_signed
                    || (out_abs == 0 && emitted_abs >= final_mag as f64));
            (out, done_now, base, sign, final_signed)
        };
        let _ = (base, sign);
        self.emitted += out;
        if done {
            self.final_target = self.emitted;
            self.phys = None;
            self.base = self.emitted;
            self.batch_sign = 0.0;
            self.batch_physics = false;
            self.batch_magnitude = 0.0;
            self.quantum = 1;
        } else {
            self.final_target = final_signed;
        }
        if out != 0 {
            Some(out as i32)
        } else {
            None
        }
    }
}

fn choose_physics(eff: &EffectiveConfig, source: InputSource, acc: &AccelState) -> bool {
    match eff.engine_mode {
        EngineMode::Physics => true,
        EngineMode::Adaptive => {
            if source == InputSource::HighResWheel {
                return true;
            }
            if acc.burst_events >= 2 {
                if let Some(interval) = acc.ewma_interval_ms {
                    return interval < 105.0;
                }
            }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
