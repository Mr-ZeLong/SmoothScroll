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
//!   [`MIN_SPEED_CAP_PX_S`]) and `MAX_STEP_OUTPUT` mirrors the WASM ±480 clamp;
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
use crate::routing::{Axis, EffectiveConfig, InputSource, RouteFlags};
use crate::settings::{EasingMode, MotionMode, Precision, WheelOutputMode};

/// Maximum absolute units emitted in one step (same clamp as the WASM engine).
pub const MAX_STEP_OUTPUT: i32 = 480;
/// High-res stop-grace drain distance in the WASM (f52 target = ±300).
const GRACE_TAIL_UNITS: f64 = 300.0;
/// A standard wheel detent in raw units.
pub const WHEEL_DETENT: f64 = 120.0;
/// Coast-brake reversal threshold measured in the real engine.
pub const COAST_BRAKE_GAP_MS: f64 = 160.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineOutput {
    pub axis: Axis,
    pub delta: i32,
}

#[derive(Clone, Debug)]
struct Segment {
    start_ms: f64,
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
    physics: bool,
    instant: bool,
    animation_time_ms: f64,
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

    /// Position/velocity profile for a Physics segment: returns eased
    /// progress `e` in [0, 1] at `now_ms` for target D (rounded) and the
    /// measured velocity profile (phase A constant v0, exponential decay with
    /// lambda until v* = 0.65*v0, then constant deceleration a = v* * lambda).
    fn physics_progress_at(&self, now_ms: f64) -> f64 {
        let d = (self.distance - 0.5).ceil().max(1.0);
        let l = (d - 1.0).max(0.0);
        if l <= 0.0 {
            return 1.0;
        }
        let t_ms = self.animation_time_ms.clamp(10.0, 1000.0);
        let t = t_ms / 1000.0;
        let v0 = 2.0 * l / t;
        let t0 = 0.04_f64.min(0.275 * t);
        let lambda = (3.0 / t).min(1350.0 / (t_ms - 80.0).max(1.0));
        let v_star = 0.65 * v0;
        let a = v_star * lambda;
        let t_exp = (v0 / v_star).ln() / lambda;
        let t_lin = v_star / a;
        let elapsed = ((now_ms - self.start_ms) / 1000.0).clamp(0.0, t0 + t_exp + t_lin);
        let pos = if elapsed <= t0 {
            -l + v0 * elapsed
        } else if elapsed <= t0 + t_exp {
            let dt = elapsed - t0;
            -l + v0 * t0 + (v0 / lambda) * (1.0 - (-lambda * dt).exp())
        } else if elapsed < t0 + t_exp + t_lin {
            // Strict `<`: `elapsed` is clamped to `t0 + t_exp + t_lin`, and at
            // that exact boundary the closed-form position can round slightly
            // negative (e.g. l=119, T=1000 ms), which would make
            // `physics_progress_at` return 0.99999... instead of 1.0 and keep
            // a physics segment pending forever. Equality falls through to the
            // `else` branch (pos = 0 -> e = 1.0).
            let dt = elapsed - t0 - t_exp;
            -l + v0 * t0 + (v0 - v_star) / lambda + v_star * dt - 0.5 * a * dt * dt
        } else {
            0.0
        };
        ((pos + l) / l).clamp(0.0, 1.0)
    }

    /// Quantised cumulative target magnitude for a Physics segment at
    /// `now_ms`: `q * floor(1 + (D - q) * e / q)` (same unified law as legacy,
    /// with the Physics velocity-profile progress; verified row-for-row,
    /// including q=12 chunk timing).
    fn physics_cumulative(&self, now_ms: f64, q: f64) -> f64 {
        if self.instant {
            return self.distance;
        }
        let d = (self.distance - 0.5).ceil().max(1.0);
        let e = self.physics_progress_at(now_ms);
        if e >= 1.0 {
            if q <= 1.0 {
                return d;
            }
            return q * ((d / q - 0.5).ceil().max(0.0));
        }
        if q <= 1.0 {
            // floor(1 + (d - 1) * e) == floor(pos + d)
            let l = (d - 1.0).max(0.0);
            return (1.0 + l * e).floor().clamp(0.0, d);
        }
        let v = (1.0 + (d - q) * e / q).floor();
        (q * v.max(0.0)).min(d)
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
        _start_ms: f64,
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
        let t_ms = animation_time_ms.clamp(10.0, 2000.0);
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
        _start_ms: f64,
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
    /// Signed final integer target of the batch.
    final_target: i64,
    /// Signed cumulative output emitted on this axis.
    emitted: i64,
    max_speed_cap: Option<f64>,
    batch_start_ms: f64,
    last_step_ms: Option<f64>,
    phys: Option<PhysState>,
    /// Legacy emission quantizer carry (signed; one baseline quantum per
    /// segment is added at event creation).
    legacy_residual: f64,
    accel: AccelState,
    last_source: Option<InputSource>,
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
            final_target: 0,
            emitted: 0,
            max_speed_cap: None,
            batch_start_ms: 0.0,
            last_step_ms: None,
            phys: None,
            legacy_residual: 0.0,
            accel: AccelState::default(),
            last_source: None,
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
    pub fn on_wheel(
        &mut self,
        axis: Axis,
        delta: f64,
        at_ms: f64,
        effective: &EffectiveConfig,
        _flags: &RouteFlags,
        source: InputSource,
    ) {
        if !delta.is_finite() || delta.abs() < 1e-9 {
            return;
        }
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
    pub fn step(&mut self, dt_ms: f64, now_ms: f64) -> Vec<EngineOutput> {
        let now = now_ms;
        let dt = dt_ms.max(0.0);
        let mut out = Vec::new();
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
        out
    }
}

fn axis_index(axis: Axis) -> usize {
    match axis {
        Axis::Vertical => 0,
        Axis::Horizontal => 1,
    }
}

/// Minimum effective `max_speed_px_s` measured from the shipped v1.41
/// frontend + WASM: the slider starts at 600 px/s and the engine clamps any
/// positive cap below 600 up to 600. Caps 100/300/500/550/590/600 all emit
/// exactly 5 units per 120 Hz frame (15 at 25 ms, 30 at 50 ms, 600 px/s);
/// 601+ scale with the configured value (601 -> 1111 rows vs 1113 for 600 on
/// rolling 12x-120@50 ms). Zero, negative and non-finite values are
/// "unlimited" (`None`), matching the WASM.
pub const MIN_SPEED_CAP_PX_S: f64 = 600.0;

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

fn quantum_for(eff: &EffectiveConfig) -> u32 {
    if eff.wheel_output_mode == WheelOutputMode::PreserveWholeNotches {
        120
    } else {
        eff.quantum.max(1)
    }
}

impl AxisState {
    fn on_event(&mut self, p: EventParams<'_>) {
        let dir: i8 = if p.delta >= 0.0 { 1 } else { -1 };
        let dirf = dir as f64;
        let at = p.at_ms;
        let eff = p.effective;
        self.hr_precision_legacy = eff.motion_options.precision == Precision::Legacy;
        // Pending target magnitude before this event (used by the high-res
        // overflow guard below; the oracle resets the axis when queued target
        // travel would exceed 14400 units in Physics/Adaptive or 115200 in
        // legacy/cadence modes).
        let pending_before = (self.final_target - self.emitted).abs();
        // `suspend_v3_motion` (or any non-V3 route) forces the legacy engine
        // even when Physics/Adaptive was selected: default QuinticOut with
        // legacy 12-unit output, ignoring Fine precision and Pulse easing.
        // `PreserveWholeNotches` is a compatibility output for discrete-wheel
        // apps (DAWs/CAD): routing keeps it on the legacy engine with V3 off.
        // Normalise here too so direct engine users get the same contract:
        // legacy easing, whole 120-unit steps, no V3 acceleration/hand-off.
        let whole_notch = eff.wheel_output_mode == WheelOutputMode::PreserveWholeNotches;
        let mut legacy_norm;
        let eff = if whole_notch
            || (!eff.v3_active && (eff.motion_options.physics || eff.motion_options.adaptive))
        {
            legacy_norm = eff.clone();
            legacy_norm.motion_options.physics = false;
            legacy_norm.motion_options.adaptive = false;
            legacy_norm.motion_options.detent_cadence = false;
            legacy_norm.motion_options.flick_momentum = false;
            legacy_norm.motion_mode = MotionMode::Legacy;
            legacy_norm.easing_mode = EasingMode::QuinticOut;
            legacy_norm.animation_easing = true;
            legacy_norm.quantum = 12;
            &legacy_norm
        } else {
            eff
        };
        let q = quantum_for(eff);

        let phys_pending = self.phys.as_ref().is_some_and(|p| {
            !p.done || self.emitted != p.base + p.sign as i64 * p.final_magnitude()
        });
        let phys_dir = self
            .phys
            .as_ref()
            .map(|p| if p.sign >= 0.0 { 1 } else { -1 })
            .unwrap_or(0);
        let seg_active = self.segments.iter().any(|s| s.progress() < 1.0);
        let has_active = seg_active || phys_pending;
        let active_dir = if phys_pending {
            phys_dir
        } else {
            self.segments
                .iter()
                .rev()
                .find(|s| s.progress() < 1.0)
                .map(|s| if s.sign >= 0.0 { 1 } else { -1 })
                .unwrap_or(0)
        };
        let gap_prev = self
            .accel
            .last_event_ms
            .map(|prev| at - prev)
            .unwrap_or(f64::INFINITY);

        // Opposite direction while travel is pending: cancel the remainder.
        if has_active && active_dir != 0 && active_dir != dir {
            if eff.coast_brake_on_reversal && gap_prev >= COAST_BRAKE_GAP_MS {
                self.cancel_pending();
                self.accel.reset_burst();
                self.accel.last_event_ms = Some(at);
                self.accel.last_dir = dir;
                self.last_source = Some(p.source);
                return;
            }
            self.cancel_pending();
        } else if !self.segments.is_empty() && !has_active {
            // A fully finished batch (possibly still draining a speed cap).
            if self.emitted == self.final_target {
                self.clear_batch();
            }
        }

        // If a new batch starts while an old complete one is draining under a
        // speed cap with a different quantum, settle the old batch first.
        if !self.segments.is_empty() && self.quantum != q && !has_active {
            self.base = self.emitted;
            self.final_target = self.emitted;
            self.segments.clear();
        }

        // --- acceleration estimate -----------------------------------------
        let physics_like = eff.motion_options.physics
            || eff.motion_options.adaptive
            || eff.motion_options.detent_cadence;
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
        let legacy_skip_accel = direction_changed
            || reversal_pending
            || !gap_prev.is_finite()
            || gap_prev > 499.0
            // Whole-notch compatibility output must preserve the input notch
            // count: no acceleration amplification and no per-event rounding
            // of accelerated distances (3 rolling notches stay 3 notches, not
            // 4-5 whole steps).
            || whole_notch;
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
                        acc.hr_vel = rate + 0.7 * acc.hr_vel * decay;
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
            if eff.motion_options.flick_momentum
                && p.source != InputSource::HighResWheel
                && (eff.motion_options.physics || eff.motion_options.adaptive)
            {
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
                let gate = ((eff.animation_time_ms - 116.0) / 15.0).clamp(0.0, 1.0);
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

        // High-res overflow guard (f5 l44 check around target accumulation):
        // if pending + this event's target would exceed 14400 units in
        // Physics/Adaptive (115200 in legacy/cadence), the event handler
        // resets the whole axis state and drops the event. Measured at
        // physics roll12x50 boost4: event 7 at 300 ms resets; boost 3.5
        // (projected 14368) does not.
        if p.source == InputSource::HighResWheel && pending_before > 0 {
            let threshold = if eff.motion_options.physics || eff.motion_options.adaptive {
                14400.0
            } else {
                115200.0
            };
            if pending_before as f64 + distance > threshold {
                *self = AxisState::default();
                return;
            }
        }

        // Full Physics engine mode (and Adaptive once promoted): drive the
        // exact retargeted state machine (ramp -> exponential -> linear ->
        // snap) instead of additive segments.
        let adaptive_mode = eff.motion_options.adaptive && !eff.instant;
        let use_phys = (eff.motion_options.physics || eff.motion_options.adaptive) && !eff.instant;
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
            let anim = eff.animation_time_ms;
            if let Some(ph) = self.phys.as_mut() {
                // Use the velocity at the last completed step as `v_old`, not
                // the in-progress profile velocity. Events arriving before the
                // next tick then coalesce like the WASM (a cold first frame
                // has no completed step, so `v_old = 0` and the ramp is
                // constant at V from the combined target).
                let v_old = ph.v_at_step;
                ph.retarget(d_base, extra, v_old, gap_ms, phys_b, anim);
                ph.q = q;
                self.final_target = ph.base + ph.sign as i64 * ph.final_magnitude();
                self.quantum = q;
                self.last_source = Some(p.source);
                return;
            }
            if adaptive_mode && p.source != InputSource::HighResWheel {
                // Adaptive runs Pulse until a follow-up event arrives within
                // 100 ms; then the remaining target and the new target are
                // handed to the Physics integrator. High-resolution input
                // bypasses Pulse and starts in Physics immediately (the WASM
                // high-res path has no adaptive Pulse phase).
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
                        at,
                        cap,
                        anim,
                    );
                    self.batch_sign = dirf;
                    self.quantum = q;
                    self.batch_physics = true;
                    self.batch_magnitude = total_target;
                    self.batch_start_ms = at;
                    self.max_speed_cap = cap;
                    self.segments.clear();
                    self.final_target = base + dirf as i64 * ph.final_magnitude();
                    self.phys = Some(ph);
                    self.last_source = Some(p.source);
                    return;
                }
                // Not promoted: fall through to a Pulse segment with the exact
                // V3 target distance. The WASM only enters Physics from
                // Adaptive on an in-flight Pulse->Physics hand-off (or on
                // high-resolution input), never by appending a physics segment
                // to a live Pulse batch. `any_physics` target accounting only
                // counts physics segments, so mixing the two dropped the Pulse
                // target and produced a ~100 px backward jump when the second
                // notch landed 101-104 ms after the first.
                physics_chosen = false;
            } else {
                let base = self.emitted;
                let cap = effective_speed_cap(eff.max_speed_px_s);
                let ph = PhysState::new_batch(
                    target_distance,
                    0.0,
                    gap_ms,
                    phys_b,
                    base,
                    dirf,
                    q,
                    at,
                    cap,
                    anim,
                );
                self.base = base;
                self.batch_sign = dirf;
                self.quantum = q;
                self.batch_physics = true;
                self.batch_magnitude = 0.0;
                self.batch_start_ms = at;
                self.max_speed_cap = cap;
                self.segments.clear();
                self.final_target = base + dirf as i64 * ph.final_magnitude();
                self.phys = Some(ph);
                self.last_source = Some(p.source);
                return;
            }
        }

        // Physics segments run the exact single-detent velocity profile;
        // legacy/Pulse keep the per-segment eased motion model.
        let duration_ms = eff.animation_time_ms.clamp(10.0, 2000.0);

        let instant = eff.instant;
        let quantum = if instant { 1 } else { q };
        let qf = quantum as f64;
        // Whole-notch output rounds each detent to complete 120-unit notches;
        // Legacy/V3 quantisation is applied to the cumulative target instead so
        // fractional physics/acceleration distances round only at flush time.
        let distance = if quantum == 120 {
            ((distance / qf).round().max(1.0)) * qf
        } else {
            distance
        };

        // Oracle applies the event at the engine clock before the step (the
        // event timestamp can be up to one frame ahead), so eased segments
        // start from the previous step time rather than the raw event time.
        let seg_start = self.last_step_ms.unwrap_or(at);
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
            start_ms: seg_start,
            elapsed_ms: if short_legacy { duration_ms } else { 0.0 },
            duration_ms: if instant { 0.0 } else { duration_ms },
            legacy_rem: legacy_rem_init,
            legacy_e_prev: 0.0,
            distance,
            sign: dirf,
            easing: if eff.motion_options.adaptive && !physics_chosen {
                EasingMode::Pulse
            } else {
                eff.easing_mode
            },
            tail: eff.tail_to_head_ratio,
            animation_easing: if eff.motion_options.adaptive && !physics_chosen {
                true
            } else {
                eff.animation_easing
            },
            physics: physics_chosen,
            instant,
            animation_time_ms: eff.animation_time_ms,
        };

        if batch_empty {
            self.base = self.emitted;
            self.batch_sign = dirf;
            self.quantum = quantum;
            self.batch_magnitude = 0.0;
            self.batch_physics = physics_chosen;
            self.max_speed_cap = effective_speed_cap(eff.max_speed_px_s);
            self.batch_start_ms = at;
            self.cap_carry = 0.0;
            self.legacy_residual = if physics_chosen {
                0.0
            } else {
                dirf * quantum as f64
            };
            self.segments.clear();
        }
        self.batch_magnitude += seg.distance;
        self.segments.push(seg);

        self.final_target = self.base + self.batch_sign as i64 * self.flush_magnitude();
        self.last_source = Some(p.source);
    }

    fn flush_magnitude(&self) -> i64 {
        let q = self.quantum.max(1) as f64;
        // Round-half-down to the output quantum: q * ceil(sum/q - 0.5).
        // Verified against the real engine (14.4 -> 14, 28.8 -> 29, 7023.72
        // -> 7024 in Fine mode and 7020 in 12-unit mode).
        let units = (self.batch_magnitude / q - 0.5).ceil().max(0.0);
        (units * q) as i64
    }

    fn cancel_pending(&mut self) {
        self.phys = None;
        self.segments.clear();
        self.legacy_residual = 0.0;
        self.base = self.emitted;
        self.batch_sign = 0.0;
        self.batch_magnitude = 0.0;
        self.batch_physics = false;
        self.batch_start_ms = 0.0;
        self.final_target = self.emitted;
        self.quantum = 1;
        self.cap_carry = 0.0;
    }

    fn clear_batch(&mut self) {
        self.phys = None;
        self.segments.clear();
        self.legacy_residual = 0.0;
        self.base = self.emitted;
        self.batch_sign = 0.0;
        self.batch_magnitude = 0.0;
        self.batch_physics = false;
        self.batch_start_ms = 0.0;
        self.final_target = self.emitted;
        self.quantum = 1;
        self.cap_carry = 0.0;
    }

    fn step(&mut self, now: f64, dt_ms: f64) -> Option<i32> {
        self.last_step_ms = Some(now);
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
                        self.batch_start_ms = now;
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
                    self.batch_start_ms = now;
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
                        start_ms: now,
                        elapsed_ms: 0.0,
                        duration_ms: 100.0,
                        legacy_rem: GRACE_TAIL_UNITS,
                        legacy_e_prev: 0.0,
                        distance: GRACE_TAIL_UNITS,
                        sign: dir as f64,
                        easing: EasingMode::ExponentialOut,
                        tail: 5.0,
                        animation_easing: true,
                        physics: false,
                        instant: false,
                        animation_time_ms: 100.0,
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
                let max_out = self.max_out_limit(dt_ms, false) as i64;
                let out = remaining.clamp(-max_out, max_out) as i32;
                self.emitted += out as i64;
                return if out != 0 { Some(out) } else { None };
            }
            return None;
        }
        let q = self.quantum.max(1) as f64;
        let mut all_finished = true;
        let mut any_instant = false;
        let mut any_physics = false;
        let mut raw_mag = 0.0f64;
        let mut legacy_delta = 0.0f64;
        // Advance the accumulated per-segment clock by this step's dt (the
        // oracle tracks elapsed time in +176 via repeated addition).
        for seg in &mut self.segments {
            if !seg.instant {
                seg.elapsed_ms += dt_ms;
            }
        }
        for seg in &mut self.segments {
            if seg.physics && !seg.instant {
                any_physics = true;
                let phys_now = seg.start_ms + seg.elapsed_ms;
                if seg.physics_progress_at(phys_now) >= 1.0 {
                    raw_mag += seg.physics_cumulative(phys_now, q);
                } else {
                    all_finished = false;
                    raw_mag += seg.physics_cumulative(phys_now, q);
                }
                continue;
            }
            if seg.instant {
                any_instant = true;
                raw_mag += seg.distance;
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

        let target_total = if all_finished || any_instant {
            self.final_target
        } else if any_physics || self.batch_physics {
            // Cadence/physics-shaped legacy segments keep the cumulative-sum
            // quantizer.
            let mut t = if q <= 1.0 {
                raw_mag.floor() as i64
            } else {
                ((raw_mag / q).floor() * q) as i64
            };
            if all_finished || any_instant {
                t = (self.final_target - self.base) * if self.batch_sign >= 0.0 { 1 } else { -1 };
            }
            self.base + self.batch_sign as i64 * t
        } else {
            let l30 = legacy_delta + self.legacy_residual;
            let n = (l30 / q).trunc() * q;
            self.legacy_residual = l30 - n;
            self.emitted + n as i64
        };
        let mut target_total = target_total;
        if all_finished || any_instant {
            target_total = self.final_target;
        }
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
                    if self.batch_physics {
                        // Physics path normally uses step_phys; keep the
                        // cumulative fallback consistent for hand-offs.
                        let elapsed_ms = (now - self.batch_start_ms).max(0.0);
                        let allowed = (cap * elapsed_ms / 1000.0).floor() as i64;
                        if self.batch_sign >= 0.0 {
                            target_total = target_total.min(self.base + allowed);
                        } else {
                            target_total = target_total.max(self.base - allowed);
                        }
                    } else {
                        let remaining = self.final_target - self.emitted;
                        let desired = if all_finished {
                            let q = self.quantum.max(1) as f64;
                            // Raw remainder from the unrounded batch target
                            // (axis+248 = -(batch_magnitude - |emitted-base|)).
                            let emitted_abs =
                                ((self.emitted - self.base) as f64 * self.batch_sign).abs();
                            let r = (self.batch_magnitude - emitted_abs).max(0.0);
                            let raw = if r <= 2.0 * q {
                                // Includes r == 0: cap-limited chunks can emit
                                // past the unrounded batch target when rounding
                                // up made `final_target > batch_magnitude`;
                                // the quantised remainder up to `remaining`
                                // still has to go out or the drain stalls with
                                // `emitted != final_target` forever.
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
                            // Never step past the final target in one frame;
                            // a geometric chunk that overshoots the remaining
                            // distance can otherwise leave `emitted` beyond
                            // `final_target` while `r` is already 0.
                            if remaining >= 0 {
                                raw.min(remaining)
                            } else {
                                raw.max(remaining)
                            }
                        } else {
                            remaining
                        };
                        // Whole-notch mode keeps capped output on whole 120-unit
                        // boundaries by banking the rate budget until a notch
                        // is affordable; q=1/q=12 spend the budget in single
                        // units exactly like before.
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
        }
        let max_out = if self.batch_physics && !any_instant {
            MAX_STEP_OUTPUT
        } else {
            self.max_out_limit(dt_ms, any_instant)
        };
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
                self.clear_batch();
            }
            return None;
        }
        if !any_physics && !self.batch_physics && want_out != want {
            self.legacy_residual += (want - want_out) as f64;
        }
        self.emitted += want_out;

        if (all_finished || any_instant) && self.emitted == self.final_target {
            self.clear_batch();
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
            let out = sign as i64 * out_abs;
            let final_signed = base + sign as i64 * final_mag;
            let done_now = done && self.emitted + out == final_signed;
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

    fn max_out_limit(&self, dt_ms: f64, instant: bool) -> i32 {
        if instant {
            return MAX_STEP_OUTPUT;
        }
        // The speed cap is enforced as a cumulative budget in `step()`; the
        // per-step output clamp stays the WASM ±480.
        let _ = dt_ms;
        MAX_STEP_OUTPUT
    }
}

fn choose_physics(eff: &EffectiveConfig, source: InputSource, acc: &AccelState) -> bool {
    match eff.motion_mode {
        MotionMode::Physics => true,
        MotionMode::Adaptive => {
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
mod tests {
    use super::*;
    use crate::routing::{EffectiveConfig, RouteFlags};
    use crate::settings::{AppSettings, MotionMode, MotionOptions, Precision};

    fn effective(settings: &AppSettings) -> EffectiveConfig {
        let mut e = EffectiveConfig::default_from(settings);
        e.v3_active = !matches!(e.motion_mode, MotionMode::Legacy);
        e.quantum = if settings.motion_options.precision == Precision::Unit {
            1
        } else {
            12
        };
        e
    }

    fn run(
        settings: &AppSettings,
        events: &[(f64, f64)], // (at_ms, delta)
        dt: f64,
        max_steps: usize,
    ) -> (Vec<(f64, i32)>, i32) {
        let eff = effective(settings);
        let mut engine = ScrollEngine::new();
        let mut emitted: Vec<(f64, i32)> = Vec::new();
        let mut total = 0;
        let mut ei = 0;
        let mut now = 0.0;
        for _ in 0..max_steps {
            now += dt;
            while ei < events.len() && events[ei].0 <= now + 1e-9 {
                engine.on_wheel(
                    Axis::Vertical,
                    events[ei].1,
                    events[ei].0,
                    &eff,
                    &RouteFlags::default(),
                    InputSource::Wheel,
                );
                ei += 1;
            }
            let out = engine.step(dt, now);
            for o in out {
                total += o.delta;
                emitted.push((now, o.delta));
            }
            if ei == events.len() && !engine.has_pending() {
                break;
            }
        }
        (emitted, total)
    }

    fn default_settings() -> AppSettings {
        let mut s = AppSettings::default();
        s.step_size_px = 144.0;
        s.animation_time_ms = 220.0;
        s.max_velocity = 20.0;
        s.acceleration_max = 10.0;
        s.tail_to_head_ratio = 5.0;
        s.easing_mode = EasingMode::QuinticOut;
        // The engine tests pin the original v1.41 engine defaults (12-unit
        // quantisation and the Legacy easing path); the app's default style
        // now uses Physics + Fine precision.
        s.motion_options.precision = Precision::Legacy;
        s.motion_options.physics = false;
        s.motion_options.adaptive = false;
        s
    }

    #[test]
    fn legacy_quintic_single_matches_oracle() {
        let s = default_settings();
        let (rows, total) = run(&s, &[(0.0, -120.0)], 1000.0 / 120.0, 200);
        assert_eq!(total, -144);
        let deltas: Vec<i32> = rows.iter().map(|r| r.1).collect();
        assert_eq!(deltas, vec![-24, -24, -12, -24, -12, -12, -12, -12, -12]);
        assert!((rows.last().unwrap().0 - 225.0).abs() < 0.2);
    }

    #[test]
    fn pulse_fine_single_matches_oracle() {
        let mut s = default_settings();
        s.easing_mode = EasingMode::Pulse;
        s.motion_options.precision = Precision::Unit;
        let (rows, total) = run(&s, &[(0.0, -120.0)], 1000.0 / 120.0, 200);
        assert_eq!(total, -144);
        let deltas: Vec<i32> = rows.iter().map(|r| r.1).collect();
        // From the real engine at 120 Hz (T=220, tail=5, step=144, Fine).
        let expected = vec![
            -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -4, -4, -3, -2, -2, -2, -1, -2,
            -1, -1, -1, -1,
        ];
        assert_eq!(deltas, expected);
    }

    #[test]
    fn pulse_twelve_single_matches_oracle() {
        let mut s = default_settings();
        s.easing_mode = EasingMode::Pulse;
        s.motion_options.precision = Precision::Twelve;
        // T=220, tail=5, step=144 -> 11 chunks of 12.
        let (rows, total) = run(&s, &[(0.0, -120.0)], 1000.0 / 120.0, 200);
        assert_eq!(total, -144);
        assert_eq!(rows.len(), 11);
        assert!(rows.iter().all(|r| r.1 % 12 == 0));
        assert!((rows.last().unwrap().0 - 225.0).abs() < 0.2);
    }

    #[test]
    fn legacy_acceleration_and_reversal_are_sane() {
        let s = default_settings();
        // 12 notches every 50 ms: oracle legacy total -7020.
        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
        let (_, total) = run(&s, &events, 1000.0 / 120.0, 400);
        assert!(
            (total + 7020).abs() <= 144,
            "legacy rolling total {total}, expected about -7020"
        );

        // Reversal cancels remaining travel: 4 down then 4 up.
        let mut rev: Vec<(f64, f64)> = (0..4).map(|i| (i as f64 * 50.0, -120.0)).collect();
        rev.extend((0..4).map(|i| (200.0 + i as f64 * 50.0, 120.0)));
        let (_, total) = run(&s, &rev, 1000.0 / 120.0, 400);
        assert!(
            total > 0 && total < 1500,
            "reversal should net positive; total {total}"
        );
    }

    #[test]
    fn single_detent_two_and_pulse_curves_scale_with_delta() {
        for mode in [EasingMode::QuinticOut, EasingMode::Pulse] {
            let mut s = default_settings();
            s.easing_mode = mode;
            s.motion_options.precision = Precision::Unit;
            for (delta, expected) in [(-30.0, -36), (-60.0, -72), (-120.0, -144), (-240.0, -288)] {
                let (_, total) = run(&s, &[(0.0, delta)], 1000.0 / 120.0, 300);
                assert_eq!(total, expected, "mode {mode:?} delta {delta}");
            }
        }
    }

    #[test]
    fn physics_single_settles_near_oracle() {
        let mut s = default_settings();
        s.motion_options = MotionOptions {
            physics: true,
            precision: Precision::Unit,
            ..Default::default()
        };
        let (rows, total) = run(&s, &[(0.0, -120.0)], 1000.0 / 120.0, 300);
        assert_eq!(total, -144);
        let last = rows.last().unwrap().0;
        assert!((last - 191.7).abs() < 20.0, "physics settle {last}");
        assert!(
            rows.len() >= 18 && rows.len() <= 26,
            "physics rows {}",
            rows.len()
        );
        // First output is close to the real engine's -11.
        assert!((rows[0].1 + 11).abs() <= 2, "first output {}", rows[0].1);
    }

    #[test]
    fn physics_two_detents_respond_to_cadence() {
        let mut s = default_settings();
        s.motion_options = MotionOptions {
            physics: true,
            precision: Precision::Unit,
            ..Default::default()
        };
        let cases: [(f64, i32); 6] = [
            (25.0, -297),
            (40.0, -364),
            (50.0, -430),
            (60.0, -404),
            (100.0, -338),
            (200.0, -290),
        ];
        for (gap, expected) in cases {
            // Round the event time to whole milliseconds like the platform layer.
            let events = [(0.0, -120.0), (gap.round(), -120.0)];
            let (_, total) = run(&s, &events, 1000.0 / 120.0, 400);
            assert!(
                (total - expected).abs() <= 16,
                "physics 2-event gap {gap}: got {total}, expected about {expected}"
            );
        }
    }

    #[test]
    fn physics_rolling_matches_oracle_total_within_tolerance() {
        let mut s = default_settings();
        s.motion_options = MotionOptions {
            physics: true,
            precision: Precision::Unit,
            ..Default::default()
        };
        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
        let (_, total) = run(&s, &events, 1000.0 / 120.0, 600);
        assert!(
            (total + 13069).abs() <= 900,
            "physics rolling total {total}, expected about -13069"
        );
    }

    #[test]
    fn adaptive_uses_pulse_for_single_and_physics_for_rolling() {
        let mut pulse = default_settings();
        pulse.easing_mode = EasingMode::Pulse;
        pulse.motion_options.precision = Precision::Unit;
        let mut adaptive = pulse.clone();
        adaptive.motion_options.adaptive = true;
        let (p_rows, p_total) = run(&pulse, &[(0.0, -120.0)], 1000.0 / 120.0, 200);
        let (a_rows, a_total) = run(&adaptive, &[(0.0, -120.0)], 1000.0 / 120.0, 200);
        assert_eq!(p_total, a_total);
        assert_eq!(p_rows.len(), a_rows.len());

        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
        let (_, a_total) = run(&adaptive, &events, 1000.0 / 120.0, 600);
        assert!(
            (a_total + 13069).abs() <= 900,
            "adaptive rolling total {a_total}"
        );
    }

    #[test]
    fn coast_brake_drops_reversal_after_pause() {
        let mut s = default_settings();
        s.coast_brake_on_reversal = true;
        s.easing_mode = EasingMode::Pulse;
        s.motion_options.precision = Precision::Unit;
        // Down at 0, 50; reversal at 250 (gap 200ms) should be dropped and old
        // travel stopped, then an up event at 300 starts fresh.
        let events = [
            (0.0, -120.0),
            (50.0, -120.0),
            (250.0, 120.0),
            (300.0, 120.0),
        ];
        let (_, total) = run(&s, &events, 1000.0 / 120.0, 400);
        assert!(total < 0, "coast brake should drop reversal; total {total}");
    }

    #[test]
    fn instant_mode_emits_full_distance_in_one_step() {
        let mut s = default_settings();
        s.motion_options.precision = Precision::Unit;
        let mut eff = effective(&s);
        eff.instant = true;
        let mut engine = ScrollEngine::new();
        engine.on_wheel(
            Axis::Vertical,
            -120.0,
            0.0,
            &eff,
            &RouteFlags::default(),
            InputSource::Wheel,
        );
        let out = engine.step(8.333, 8.333);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].delta, -144);
        assert!(!engine.has_pending());
    }

    #[test]
    fn max_speed_cap_preserves_total_but_stretches_time() {
        let mut s = default_settings();
        s.motion_options.precision = Precision::Unit;
        let mut capped = effective(&s);
        capped.max_speed_px_s = Some(2000.0);
        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
        let mut engine = ScrollEngine::new();
        let mut total = 0i64;
        let mut last = 0.0;
        let mut ei = 0;
        let dt = 1000.0 / 120.0;
        let mut now = 0.0;
        for _ in 0..1200 {
            now += dt;
            while ei < events.len() && events[ei].0 <= now + 1e-9 {
                engine.on_wheel(
                    Axis::Vertical,
                    events[ei].1,
                    events[ei].0,
                    &capped,
                    &RouteFlags::default(),
                    InputSource::Wheel,
                );
                ei += 1;
            }
            for o in engine.step(dt, now) {
                assert!(o.delta.abs() <= 17);
                total += o.delta as i64;
                last = now;
            }
            if ei == events.len() && !engine.has_pending() {
                break;
            }
        }
        // Acceleration still applies: total equals the uncapped rolling total
        // (oracle legacy 12@50 is about -7020; our fitted ramp lands near it).
        assert!(
            (-7600..=-6500).contains(&total),
            "capped total should match uncapped roll, got {total}"
        );
        assert!(last > 3000.0, "cap should stretch the tail; last {last}");
    }

    #[test]
    fn whole_notch_mode_emits_multiples_of_120() {
        let mut s = default_settings();
        s.motion_options.precision = Precision::Unit;
        let mut eff = effective(&s);
        eff.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
        let mut engine = ScrollEngine::new();
        engine.on_wheel(
            Axis::Vertical,
            -120.0,
            0.0,
            &eff,
            &RouteFlags::default(),
            InputSource::Wheel,
        );
        let mut all = Vec::new();
        for i in 1..=40 {
            for o in engine.step(1000.0 / 120.0, (i * 8) as f64) {
                all.push(o.delta);
            }
            if !engine.has_pending() {
                break;
            }
        }
        assert_eq!(all.iter().sum::<i32>(), -120);
        assert!(all.iter().all(|d| d % 120 == 0));
    }

    #[test]
    fn reset_clears_pending() {
        let s = default_settings();
        let eff = effective(&s);
        let mut engine = ScrollEngine::new();
        engine.on_wheel(
            Axis::Vertical,
            -120.0,
            0.0,
            &eff,
            &RouteFlags::default(),
            InputSource::Wheel,
        );
        engine.step(8.0, 8.0);
        assert!(engine.has_pending());
        engine.reset();
        assert!(!engine.has_pending());
        assert!(engine.step(8.0, 16.0).is_empty());
    }

    // -----------------------------------------------------------------------
    // Regression tests for the core-audit engine fixes (task-2).
    // -----------------------------------------------------------------------

    /// Run a single-axis scenario with an explicit effective config. Returns
    /// `(rows (time, delta), total, pending)`.
    fn run_eff(
        eff: &EffectiveConfig,
        events: &[(f64, f64)],
        dt: f64,
        max_steps: usize,
    ) -> (Vec<(f64, i32)>, i32, bool) {
        let mut engine = ScrollEngine::new();
        let mut emitted = Vec::new();
        let mut total = 0;
        let mut ei = 0;
        let mut now = 0.0;
        for _ in 0..max_steps {
            now += dt;
            while ei < events.len() && events[ei].0 <= now + 1e-9 {
                engine.on_wheel(
                    Axis::Vertical,
                    events[ei].1,
                    events[ei].0,
                    eff,
                    &RouteFlags::default(),
                    InputSource::Wheel,
                );
                ei += 1;
            }
            for o in engine.step(dt, now) {
                total += o.delta;
                emitted.push((now, o.delta));
            }
            if ei == events.len() && !engine.has_pending() {
                break;
            }
        }
        (emitted, total, engine.has_pending())
    }

    #[test]
    fn cold_physics_tiny_targets_clear_pending() {
        // A cold Physics event whose target is at most one output quantum used
        // to leave `has_pending()` true for ~430,782 s (lambda fell back to
        // 1e-6), keeping the pacer/DwmFlush active until the next event.
        // q=1: step 100/120 + high-res delta 1 -> D=0.83/1.0 <= 1;
        // q=1: touchpad delta 0.5 at step 144 -> D=0.6;
        // q=12 (Legacy/Twelve): delta 10 at step 144 -> D=12 == q;
        // q=120 (whole notch, legacy compatibility path): delta 1 -> one
        // whole-notch compatibility step (-120) and delta 60 -> -120 too.
        // Tiny cold Physics targets are covered by the q=1/q=12 cases above
        // (whole-notch mode routes to the legacy engine with V3 off, matching
        // the routing layer).
        let cases: [(u32, f64, f64, InputSource, i32); 6] = [
            (1, 100.0, -1.0, InputSource::HighResWheel, -1),
            (1, 120.0, -1.0, InputSource::HighResWheel, -1),
            (1, 144.0, -0.5, InputSource::Touchpad, -1),
            (12, 144.0, -10.0, InputSource::HighResWheel, -12),
            (120, 144.0, -1.0, InputSource::HighResWheel, -120),
            (120, 144.0, -60.0, InputSource::HighResWheel, -120),
        ];
        let dt = 1000.0 / 120.0;
        for (q, step, delta, source, expected_total) in cases {
            let mut s = AppSettings::default();
            s.step_size_px = step;
            let mut eff = effective(&s);
            eff.quantum = q;
            if q == 120 {
                eff.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
            }
            let mut engine = ScrollEngine::new();
            engine.on_wheel(
                Axis::Vertical,
                delta,
                0.0,
                &eff,
                &RouteFlags::default(),
                source,
            );
            let mut total = 0;
            let mut steps = 0;
            let mut now = 0.0;
            for _ in 0..1200 {
                now += dt;
                steps += 1;
                for o in engine.step(dt, now) {
                    total += o.delta;
                }
                if !engine.has_pending() {
                    break;
                }
            }
            assert!(
                !engine.has_pending(),
                "q={q} step={step} delta={delta}: still pending after {steps} steps"
            );
            assert_eq!(total, expected_total, "q={q} step={step} delta={delta}");
            assert!(
                steps <= 40,
                "q={q} step={step} delta={delta}: took {steps} steps"
            );
        }
    }

    #[test]
    fn physics_reduction_factors_are_applied() {
        // `extra = (distance - d_base).max(0)` dropped every factor below 1, so
        // Alt precision, low device-speed/post-accel multipliers, low zoom
        // sensitivity and screen-span < 1 silently scrolled the full 144 px in
        // the default Physics mode.
        let s = AppSettings::default(); // Physics 144/260/20/4, Fine (q=1)
        let cases: [(f64, f64, i32); 7] = [
            (1.0, 1.0, -144),
            (0.35, 1.0, -50),  // Alt precision
            (0.25, 1.0, -36),  // device speed multiplier 0.25
            (1.0, 0.85, -122), // <1080p monitor span
            (0.35, 0.85, -43), // combined: 144*0.35*0.85 = 42.84 -> 43
            (1.5, 1.0, -216),  // >1 still applies
            (1.0, 1.35, -194), // >1 span still applies
        ];
        for (scale, span, expected) in cases {
            let mut eff = effective(&s);
            eff.quantum = 1;
            eff.speed_scale = scale;
            eff.screen_span_scale = span != 1.0;
            eff.screen_span_factor = span;
            let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], 1000.0 / 120.0, 400);
            assert!(
                !pending,
                "scale={scale} span={span}: pending, rows={rows:?}"
            );
            assert_eq!(total, expected, "scale={scale} span={span} rows={rows:?}");
        }
    }

    #[test]
    fn adaptive_gap_101_to_104_matches_oracle_without_backward_jump() {
        // T=220, am=10, mv=20, Pulse+Fine+Adaptive, two -120 notches.
        // Golden rows/totals from the shipped WASM (`research/engine/oracle.js`).
        // Before the fix, gaps 101-104 ms mixed a physics segment into the live
        // Pulse batch and emitted +105 px opposite to the scroll direction at
        // ~108 ms (gap 103). All four gaps now match the oracle row-for-row.
        let mut s = default_settings();
        s.easing_mode = EasingMode::Pulse;
        s.motion_options.precision = Precision::Unit;
        s.motion_options.adaptive = true;
        let eff = effective(&s);
        let cases: [(f64, i32, &[i32]); 4] = [
            (
                101.0,
                -337,
                &[
                    -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -24,
                    -23, -20, -17, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1,
                    -1, -1, -1,
                ],
            ),
            (
                102.0,
                -336,
                &[
                    -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -23,
                    -24, -20, -16, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1,
                    -1, -1, -1,
                ],
            ),
            (
                103.0,
                -334,
                &[
                    -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -23,
                    -23, -20, -16, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1,
                    -1, -1,
                ],
            ),
            (
                104.0,
                -333,
                &[
                    -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -16, -21, -22,
                    -24, -20, -16, -13, -11, -10, -7, -7, -5, -4, -3, -3, -2, -2, -2, -1, -1, -1,
                    -1, -1,
                ],
            ),
        ];
        for (gap, expected_total, expected_ys) in cases {
            let (rows, total, pending) =
                run_eff(&eff, &[(0.0, -120.0), (gap, -120.0)], 1000.0 / 120.0, 600);
            assert!(!pending, "gap={gap}");
            assert_eq!(total, expected_total, "gap={gap}");
            assert!(
                rows.iter().all(|r| r.1 <= 0),
                "gap={gap}: backward step in {rows:?}"
            );
            let ys: Vec<i32> = rows.iter().map(|r| r.1).collect();
            assert_eq!(ys, expected_ys, "gap={gap}");
        }
    }

    #[test]
    fn physics_hitch_step_is_clamped_and_matches_oracle() {
        // Rolling 12x-120 every 20 ms stepped at dt=50 ms (a frame hitch). The
        // WASM clamps each output to ±480; core used to emit 834 at 150 ms.
        // With the same-frame coalescing fix this also matches the oracle rows
        // exactly (175/321/480...).
        let s = AppSettings::default(); // Physics 144/260/20/4, Fine, v3
        let eff = effective(&s);
        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 20.0, -120.0)).collect();
        let (rows, total, pending) = run_eff(&eff, &events, 50.0, 200);
        assert!(!pending);
        assert_eq!(total, -3957);
        assert!(
            rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
            "step exceeded ±{MAX_STEP_OUTPUT}: {rows:?}"
        );
        assert_eq!(
            rows,
            vec![
                (50.0, -175),
                (100.0, -321),
                (150.0, -480),
                (200.0, -480),
                (250.0, -480),
                (300.0, -480),
                (350.0, -480),
                (400.0, -480),
                (450.0, -480),
                (500.0, -101),
            ]
        );
    }

    #[test]
    fn same_frame_events_coalesce_like_oracle() {
        // Events delivered before the next tick are coalesced by the WASM: the
        // pending target accumulates and the retarget uses the velocity at the
        // last completed step (`v_at_step`), not the in-progress profile
        // velocity. Core used to produce a visibly softer first frame.
        let s = AppSettings::default(); // Physics 144/260/20/4, Fine, v3
        let eff = effective(&s);
        let dt = 1000.0 / 120.0;

        // Two notches in one 120 Hz frame: 0 and 5 ms (oracle total -288).
        let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0), (5.0, -120.0)], dt, 400);
        assert!(!pending);
        assert_eq!(total, -288);
        assert_eq!(
            rows.iter().map(|r| r.1).collect::<Vec<_>>(),
            vec![
                -19, -18, -19, -18, -18, -18, -17, -15, -15, -13, -13, -12, -12, -10, -10, -9, -9,
                -7, -7, -6, -6, -4, -4, -3, -3, -1, -1, -1
            ]
        );

        // Two notches in one 60 Hz frame: 0 and 10 ms (oracle total -288).
        let (rows, total, pending) =
            run_eff(&eff, &[(0.0, -120.0), (10.0, -120.0)], 1000.0 / 60.0, 200);
        assert!(!pending);
        assert_eq!(total, -288);
        assert_eq!(
            rows.iter().map(|r| r.1).collect::<Vec<_>>(),
            vec![-37, -37, -36, -32, -28, -25, -22, -19, -16, -13, -10, -7, -4, -2]
        );

        // Same-frame follower after a completed step: 0, 20, 22 ms (oracle -433).
        // The third event uses the velocity from the last step (before the 20 ms
        // retarget), not the freshly reset profile velocity.
        let (rows, total, pending) = run_eff(
            &eff,
            &[(0.0, -120.0), (20.0, -120.0), (22.0, -120.0)],
            dt,
            400,
        );
        assert!(!pending);
        assert_eq!(total, -433);
        assert_eq!(
            rows.iter().map(|r| r.1).collect::<Vec<_>>(),
            vec![
                -10, -9, -12, -17, -21, -22, -24, -23, -23, -21, -20, -19, -18, -17, -17, -15, -15,
                -14, -13, -12, -12, -11, -10, -9, -9, -7, -7, -6, -5, -5, -3, -3, -2, -1, -1
            ]
        );
    }

    #[test]
    fn physics_cap_drain_terminates_when_target_rounds_up() {
        // q=12, target 42.3 -> final_magnitude 48; with a low cap the rate
        // chunks can emit past the raw target. `r <= 0` used to force
        // desired_abs = 0 while 48 - emitted was still owed, so the drain
        // stalled with `done == true` and has_pending() true forever.
        let mut s = AppSettings::default();
        s.step_size_px = 42.3;
        s.animation_time_ms = 1356.0;
        s.acceleration_max = 2.6;
        s.max_velocity = 21.6;
        s.motion_options.precision = Precision::Twelve;
        s.motion_options.physics = true;
        s.max_speed_px_s = Some(175.795);
        let mut eff = effective(&s);
        eff.quantum = 12;
        let (rows, total, pending) = run_eff(&eff, &[(2.856, -120.0)], 25.0, 400);
        assert!(!pending, "cap drain stalled: rows={rows:?}");
        assert_eq!(total, -48);
    }

    #[test]
    fn ring_cap_drain_terminates_when_emitted_passes_batch_target() {
        // Legacy q=12, step 100: raw batch_magnitude 100 -> final_target 96.
        // With cap 500 the rate-limited ring emits ~104 before the segment
        // finishes, so `r = batch_magnitude - emitted_abs` clamps to 0 while
        // `remaining` is negative. The old `r <= 0 -> desired = 0` stalled the
        // drain forever; the geometric chunk could also overshoot final_target.
        let mut s = AppSettings::default();
        s.step_size_px = 100.0;
        s.max_speed_px_s = Some(500.0);
        let mut eff = effective(&s);
        eff.quantum = 12;
        let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], 1000.0 / 120.0, 400);
        assert!(!pending, "ring cap drain stalled: rows={rows:?}");
        assert_eq!(total, -96);
    }

    #[test]
    fn physics_segment_end_position_snaps_to_complete() {
        // Adaptive fall-through used to create physics-shaped segments. For
        // l=119 and T=1000 ms the closed-form end position rounded slightly
        // negative, so `physics_progress_at` reported 0.99999... at the clamped
        // end time and `all_finished` never became true (stuck segment).
        let seg = Segment {
            start_ms: 0.0,
            elapsed_ms: 0.0,
            duration_ms: 1000.0,
            legacy_rem: 0.0,
            legacy_e_prev: 0.0,
            distance: 120.0,
            sign: -1.0,
            easing: EasingMode::Pulse,
            tail: 5.0,
            animation_easing: true,
            physics: true,
            instant: false,
            animation_time_ms: 1000.0,
        };
        // t0 + t_exp + t_lin ~= 1015.05 ms.
        let end_ms = 1016.0;
        assert_eq!(seg.physics_progress_at(end_ms), 1.0);
        assert_eq!(seg.physics_cumulative(end_ms, 1.0), 120.0);
    }

    // -----------------------------------------------------------------------
    // Round 3 leftovers: cap floor 600, whole-notch + cap contract, same-frame
    // micro-delta residual, dt=0 first-step baseline.
    // -----------------------------------------------------------------------

    #[test]
    fn speed_cap_floor_600_matches_oracle() {
        let s = AppSettings::default(); // Physics 144/260/20/4, Fine (q=1)
        let base_eff = effective(&s);
        let dt = 1000.0 / 120.0;

        // Oracle (WASM + frontend slider min 600): caps 100/300/500/550/590/600
        // all emit exactly 5 units/frame at 120 Hz: 27 x -5, then 7 x -1, -2
        // (35 rows, total -144). 601 is still identical on this short trace.
        let mut expected = vec![-5i32; 27];
        expected.extend(std::iter::repeat_n(-1, 7));
        expected.push(-2);
        for cap in [100.0, 300.0, 500.0, 550.0, 590.0, 600.0, 601.0] {
            let mut eff = base_eff.clone();
            eff.max_speed_px_s = Some(cap);
            let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], dt, 400);
            assert!(!pending, "cap={cap}");
            assert_eq!(total, -144, "cap={cap}");
            assert_eq!(
                rows.iter().map(|r| r.1).collect::<Vec<_>>(),
                expected,
                "cap={cap}"
            );
        }

        // Above the floor the configured value scales the budget: 650 rows
        // match the oracle (one -6 every few frames, 28 rows).
        let mut eff = base_eff.clone();
        eff.max_speed_px_s = Some(650.0);
        let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], dt, 400);
        assert!(!pending);
        assert_eq!(total, -144);
        assert_eq!(
            rows.iter().map(|r| r.1).collect::<Vec<_>>(),
            vec![
                -5, -5, -6, -5, -6, -5, -5, -6, -5, -6, -5, -6, -5, -5, -6, -5, -6, -5, -5, -6, -5,
                -6, -5, -6, -5, -5, -3, -1
            ]
        );

        // Rolling 12x-120@50ms: caps 590 and 600 both finish in 1113 rows at
        // 9275 ms (total -5508); cap 601 finishes in 1111 rows at 9258.33 ms.
        // This pins the floor to 600 (not 590/601), matching the WASM.
        let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
        for (cap, n_rows, last_ms) in [
            (590.0, 1113usize, 9275.0),
            (600.0, 1113, 9275.0),
            (601.0, 1111, 9258.333333333334),
        ] {
            let mut eff = base_eff.clone();
            eff.max_speed_px_s = Some(cap);
            let (rows, total, pending) = run_eff(&eff, &events, dt, 2000);
            assert!(!pending, "cap={cap}");
            assert_eq!(total, -5508, "cap={cap}");
            assert_eq!(rows.len(), n_rows, "cap={cap}");
            let last = rows.last().expect("rows").0;
            assert!((last - last_ms).abs() < 1e-3, "cap={cap} last={last}");
        }
    }

    #[test]
    fn whole_notch_cap_emits_only_whole_notches_and_preserves_total() {
        let dt = 1000.0 / 120.0;
        let mut legacy = AppSettings::default();
        legacy.motion_options.precision = Precision::Unit;
        legacy.motion_options.physics = false;
        let physics = AppSettings::default();
        let make_eff = |s: &AppSettings, cap: Option<f64>| -> EffectiveConfig {
            let mut eff = effective(s);
            eff.quantum = 120;
            eff.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
            eff.max_speed_px_s = cap;
            eff
        };
        for (name, s) in [("legacy", &legacy), ("physics", &physics)] {
            // No-cap single -120: unchanged one-shot whole notch on first step.
            let (rows, total, pending) = run_eff(&make_eff(s, None), &[(0.0, -120.0)], dt, 400);
            assert!(!pending, "{name} no-cap");
            assert_eq!(total, -120, "{name} no-cap");
            assert_eq!(rows.len(), 1, "{name} no-cap rows={rows:?}");
            assert_eq!(rows[0].1, -120);
            assert!(
                (rows[0].0 - dt).abs() < 1e-6,
                "{name} no-cap ms={}",
                rows[0].0
            );

            // Caps <= 600 floor to 600 px/s: 120 units at 600 px/s = 200 ms,
            // emitted as one whole notch (no -16/-17 chunks).
            for cap in [500.0, 600.0] {
                let (rows, total, pending) =
                    run_eff(&make_eff(s, Some(cap)), &[(0.0, -120.0)], dt, 400);
                assert!(!pending, "{name} cap={cap}");
                assert_eq!(total, -120, "{name} cap={cap}");
                assert_eq!(
                    rows.iter().map(|r| r.1).collect::<Vec<_>>(),
                    vec![-120],
                    "{name} cap={cap} rows={rows:?}"
                );
                assert!(
                    (rows[0].0 - 200.0).abs() < 1e-6,
                    "{name} cap={cap} ms={}",
                    rows[0].0
                );
            }

            // Cap 2000: headroom is 16.67 units/frame, so the budget needs 8
            // frames (133.3 units) before one whole notch is affordable at
            // 66.67 ms.
            let (rows, total, pending) =
                run_eff(&make_eff(s, Some(2000.0)), &[(0.0, -120.0)], dt, 400);
            assert!(!pending, "{name} cap=2000");
            assert_eq!(total, -120);
            assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![-120]);
            assert!(
                (rows[0].0 - 8.0 * dt).abs() < 1e-6,
                "{name} cap=2000 ms={}",
                rows[0].0
            );

            // Rolling three notches: cap preserves the uncapped total, every
            // row stays a whole multiple of 120, and the state clears.
            let events = [(0.0, -120.0), (50.0, -120.0), (100.0, -120.0)];
            let (_, uncapped_total, uncapped_pending) =
                run_eff(&make_eff(s, None), &events, dt, 4000);
            assert!(!uncapped_pending, "{name} uncapped rolling");
            for cap in [500.0, 600.0, 2000.0, 100_000.0] {
                let (rows, total, pending) = run_eff(&make_eff(s, Some(cap)), &events, dt, 4000);
                assert!(!pending, "{name} rolling cap={cap}");
                assert_eq!(total, uncapped_total, "{name} rolling cap={cap}");
                assert!(
                    rows.iter().all(|r| r.1 % 120 == 0),
                    "{name} rolling cap={cap} rows={rows:?}"
                );
                assert!(
                    rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
                    "{name} rolling cap={cap} rows={rows:?}"
                );
            }
        }
    }

    #[test]
    fn whole_notch_preserves_notch_count_without_acceleration() {
        // PreserveWholeNotches is the discrete-wheel compatibility output:
        // V3 off, no acceleration amplification, one input notch -> one whole
        // 120-unit notch (multi-notch and sub-notch events round to nearest
        // whole notch with a one-notch minimum). Under cap 600 the rate budget
        // emits exactly 600 px/s: rolling notches at 200/400/600 ms.
        let dt = 1000.0 / 120.0;
        let mut legacy = AppSettings::default();
        legacy.motion_options.precision = Precision::Unit;
        legacy.motion_options.physics = false;
        let mut physics_cfg = AppSettings::default();
        physics_cfg.motion_options.physics = true;
        for (name, mut s) in [("legacy", legacy), ("physics-config", physics_cfg)] {
            s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
            let mut eff = effective(&s);
            eff.quantum = 120;
            eff.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;

            // Three rolling notches @50 ms: exactly three -120 rows (the old
            // accelerated path emitted -480 legacy / -600 physics).
            let events = [(0.0, -120.0), (50.0, -120.0), (100.0, -120.0)];
            let (rows, total, pending) = run_eff(&eff, &events, dt, 2000);
            assert!(!pending, "{name}");
            assert_eq!(total, -360, "{name}");
            assert_eq!(
                rows.iter().map(|r| r.1).collect::<Vec<_>>(),
                vec![-120, -120, -120],
                "{name} rows={rows:?}"
            );

            // Four notches -> four rows; two double-notches -> two rows.
            let ev4 = [
                (0.0, -120.0),
                (50.0, -120.0),
                (100.0, -120.0),
                (150.0, -120.0),
            ];
            let (_, t4, p4) = run_eff(&eff, &ev4, dt, 2000);
            assert!(!p4, "{name} 4x");
            assert_eq!(t4, -480, "{name} 4x");
            let ev2 = [(0.0, -240.0), (50.0, -240.0)];
            let (rows, t2, p2) = run_eff(&eff, &ev2, dt, 2000);
            assert!(!p2, "{name} 2x240");
            assert_eq!(t2, -480, "{name} 2x240");
            // Each 240 event rounds to two notches; legacy q=120 emits one
            // 120-unit step per quantum, so two events -> four -120 rows.
            assert_eq!(rows.len(), 4, "{name} 2x240 rows={rows:?}");
            assert!(
                rows.iter().all(|r| r.1 == -120),
                "{name} 2x240 rows={rows:?}"
            );

            // Whole-notch + cap budget: 3 rolling notches at cap 600 emit at
            // exactly 200/400/600 ms (24 frames of 5 units each per notch).
            let mut capped = eff.clone();
            capped.max_speed_px_s = Some(600.0);
            let (rows, tc, pc) = run_eff(&capped, &events, dt, 2000);
            assert!(!pc, "{name} capped");
            assert_eq!(tc, -360, "{name} capped");
            assert_eq!(
                rows.iter().map(|r| r.1).collect::<Vec<_>>(),
                vec![-120, -120, -120],
                "{name} capped rows={rows:?}"
            );
            for (i, r) in rows.iter().enumerate() {
                assert!(
                    (r.0 - 200.0 * (i + 1) as f64).abs() < 1e-6,
                    "{name} capped ms={rows:?}"
                );
            }
        }
    }

    #[test]
    fn dt_zero_first_step_emits_baseline_quantum_like_oracle() {
        fn deltas(engine: &mut ScrollEngine, dt: f64, now: f64) -> Vec<i32> {
            engine.step(dt, now).iter().map(|o| o.delta).collect()
        }
        let dt = 1000.0 / 120.0;

        // Physics Fine (default 144/260/20/4): one baseline unit at dt=0; a
        // second dt=0 step emits nothing and does not advance time, so the
        // following 8.33 ms steps are -9, -9 (oracle: -1, 0, -9, -9).
        let s = AppSettings::default();
        let eff = effective(&s);
        let mut engine = ScrollEngine::new();
        engine.on_wheel(
            Axis::Vertical,
            -120.0,
            0.0,
            &eff,
            &RouteFlags::default(),
            InputSource::Wheel,
        );
        assert_eq!(deltas(&mut engine, 0.0, 0.0), vec![-1]);
        assert_eq!(deltas(&mut engine, 0.0, 0.0), Vec::<i32>::new());
        assert_eq!(deltas(&mut engine, dt, dt), vec![-9]);
        assert_eq!(deltas(&mut engine, dt, 2.0 * dt), vec![-9]);

        // dt=1 ms sequence for the same state (oracle: -2,-1,-1,-1,-1,-1).
        let mut engine = ScrollEngine::new();
        engine.on_wheel(
            Axis::Vertical,
            -120.0,
            0.0,
            &eff,
            &RouteFlags::default(),
            InputSource::Wheel,
        );
        let mut rows = Vec::new();
        for i in 1..=6 {
            rows.push(deltas(&mut engine, 1.0, i as f64));
        }
        assert_eq!(
            rows,
            vec![vec![-2], vec![-1], vec![-1], vec![-1], vec![-1], vec![-1]]
        );

        // Negative and NaN dt clamp to 0 (`dt_ms.max(0.0)`), behaving like a
        // zero-length tick; the oracle was not probed for negative dt, but
        // these cannot advance time or panic.
        for bad_dt in [-8.0, f64::NAN] {
            let mut engine = ScrollEngine::new();
            engine.on_wheel(
                Axis::Vertical,
                -120.0,
                0.0,
                &eff,
                &RouteFlags::default(),
                InputSource::Wheel,
            );
            assert_eq!(deltas(&mut engine, bad_dt, 0.0), vec![-1], "dt={bad_dt}");
            assert_eq!(
                deltas(&mut engine, 0.0, 0.0),
                Vec::<i32>::new(),
                "dt={bad_dt}"
            );
        }

        // Legacy/Pulse and q=12: the first dt=0 step emits the baseline
        // quantum (-q); oracle rows afterwards match exactly.
        let mut legacy = AppSettings::default();
        legacy.animation_time_ms = 220.0;
        legacy.acceleration_max = 10.0;
        legacy.max_velocity = 20.0;
        legacy.easing_mode = EasingMode::QuinticOut;
        legacy.motion_options.precision = Precision::Unit;
        legacy.motion_options.physics = false;
        legacy.motion_options.adaptive = false;
        #[allow(clippy::type_complexity)]
        let cases: [(&str, AppSettings, u32, Vec<i32>, Vec<i32>); 4] = [
            ("legacy-unit", legacy.clone(), 1, vec![-25], vec![-21]),
            (
                "legacy-q12",
                {
                    let mut s = legacy.clone();
                    s.motion_options.precision = Precision::Legacy;
                    s
                },
                12,
                vec![-12],
                vec![-24],
            ),
            (
                "pulse-unit",
                {
                    let mut s = legacy.clone();
                    s.easing_mode = EasingMode::Pulse;
                    s
                },
                1,
                vec![-2],
                vec![-7],
            ),
            (
                "physics-q12",
                {
                    let mut s = AppSettings::default();
                    s.motion_options.precision = Precision::Twelve;
                    s.motion_options.physics = true;
                    s
                },
                12,
                vec![],
                vec![-12],
            ),
        ];
        for (name, settings, q, third, fourth) in cases {
            let mut eff = effective(&settings);
            eff.quantum = q;
            let mut engine = ScrollEngine::new();
            engine.on_wheel(
                Axis::Vertical,
                -120.0,
                0.0,
                &eff,
                &RouteFlags::default(),
                InputSource::Wheel,
            );
            assert_eq!(
                deltas(&mut engine, 0.0, 0.0),
                vec![-(q as i32)],
                "{name} first"
            );
            assert_eq!(
                deltas(&mut engine, 0.0, 0.0),
                Vec::<i32>::new(),
                "{name} second"
            );
            assert_eq!(deltas(&mut engine, dt, dt), third, "{name} 8.33ms");
            assert_eq!(deltas(&mut engine, dt, 2.0 * dt), fourth, "{name} 16.67ms");
        }
    }

    #[test]
    fn same_frame_tiny_deltas_preserve_totals_known_residual() {
        // Same-frame clusters with tiny per-event targets (4-10 units) match
        // the WASM in total and first-frame output, but middle rows can drift
        // by up to ~2 units/frame. Probe results show the WASM's same-frame
        // retarget is timestamp-sensitive for micro-deltas: the fitted cold
        // velocity is 103 px/s (base) vs 117 for 3x-4 @0/2/4, 140 vs 151/174
        // for 4x-4 variants, 177 vs 208/228 for 5x-4 variants; all-equal
        // timestamps take the base path, while later timestamps (e.g. last at
        // >=4-6 ms) can run faster (4x-4 @0/0/0/0 and @0/2/4/6 differ; four
        // -10 @0/2/4/6 matches but @0/5/10/15 differs). This is not reachable
        // by the cold-V model (no single-distance V fits the 4x-4 fast trace)
        // and needs the WASM's timestamp-dependent retarget internals, so it
        // is left as a documented residual rather than risking the 174
        // row-exact oracle vectors. Lock total, first rows and direction so a
        // future change cannot regress them; see the audit report.
        let s = AppSettings::default();
        let eff = effective(&s);
        let dt = 1000.0 / 120.0;
        #[allow(clippy::type_complexity)]
        let cases: [(Vec<(f64, f64)>, i32, &[i32]); 4] = [
            (
                vec![(0.0, -4.0), (2.0, -4.0), (4.0, -4.0), (6.0, -4.0)],
                -19,
                &[-2, -1],
            ),
            (
                vec![(0.0, -4.0), (5.0, -4.0), (10.0, -4.0), (15.0, -4.0)],
                -19,
                &[-1, -1],
            ),
            (
                vec![(0.0, -10.0), (5.0, -10.0), (10.0, -10.0), (15.0, -10.0)],
                -48,
                &[-2, -2],
            ),
            (
                vec![(0.0, -10.0), (2.0, -10.0), (4.0, -10.0), (6.0, -10.0)],
                -48,
                &[-4, -3],
            ),
        ];
        for (events, expected_total, first_rows) in cases {
            let (rows, total, pending) = run_eff(&eff, &events, dt, 600);
            assert!(!pending, "events={events:?}");
            assert_eq!(total, expected_total, "events={events:?}");
            assert!(
                rows.iter().all(|r| r.1 <= 0),
                "events={events:?} rows={rows:?}"
            );
            let ys: Vec<i32> = rows.iter().map(|r| r.1).collect();
            assert_eq!(
                &ys[..first_rows.len()],
                first_rows,
                "events={events:?} first rows={ys:?}"
            );
        }
    }
}
