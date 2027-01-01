//! Deterministic property / fuzz tests for `ScrollEngine` (std only).
//!
//! These mirror the scratch fuzz harness from the 2026-12-31 core audit so
//! the invariants are tracked in the repository:
//!  * no panic, |step| <= MAX_STEP_OUTPUT, no zero-delta output;
//!  * every emitted frame's sign equals the sign of the most recently
//!    processed wheel event on that axis (direction invariant);
//!  * every event sequence drains (`has_pending() == false`) within the cap
//!    tail budget and stays idle afterwards;
//!  * explicit scenarios for cap + reversal, tiny/sub-quantum events followed
//!    by a reversal (coast brake), and mid-batch quantum (precision) changes.

#![allow(clippy::field_reassign_with_default)]

use smoothscroll_core::engine::{ScrollEngine, MAX_STEP_OUTPUT};
use smoothscroll_core::mode::{Axis, EffectiveConfig, InputSource};
use smoothscroll_core::settings::{
    AppSettings, EasingMode, MotionOptions, Precision, WheelOutputMode,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.range(xs.len() as u64) as usize]
    }
    fn chance(&mut self, n: u64) -> bool {
        self.range(n) == 0
    }
}

#[derive(Clone, Copy, Debug)]
struct Ev {
    at: f64,
    delta: f64,
    source: InputSource,
    axis: Axis,
}

fn axis_idx(a: Axis) -> usize {
    match a {
        Axis::Vertical => 0,
        Axis::Horizontal => 1,
    }
}

fn random_config(rng: &mut Rng) -> EffectiveConfig {
    let mut s = AppSettings::default();
    s.step_size_px = rng.pick(&[10.0, 60.0, 120.0, 144.0, 200.0, 500.0]);
    s.animation_time_ms = rng.pick(&[10.0, 50.0, 100.0, 220.0, 260.0, 500.0, 1500.0, 2000.0]);
    s.animation_time_enabled = !rng.chance(10);
    s.acceleration_max = rng.pick(&[1.0, 4.0, 10.0, 20.0]);
    s.max_velocity = rng.pick(&[5.0, 20.0, 50.0]);
    s.tail_to_head_ratio = rng.pick(&[1.0, 5.0, 20.0]);
    s.easing_mode = rng.pick(&[
        EasingMode::QuinticOut,
        EasingMode::Pulse,
        EasingMode::ExponentialOut,
        EasingMode::Linear,
        EasingMode::CubicOut,
    ]);
    s.animation_easing = !rng.chance(8);
    s.motion_options = MotionOptions {
        precision: rng.pick(&[Precision::Legacy, Precision::Unit, Precision::Twelve]),
        cancel_on_reversal: rng.chance(2),
        detent_cadence: rng.chance(2),
        physics: rng.chance(2),
        adaptive: rng.chance(3),
        flick_momentum: rng.chance(2),
        ..MotionOptions::default()
    };
    s.wheel_output_mode = rng.pick(&[
        WheelOutputMode::SmoothPulses,
        WheelOutputMode::SmoothPulses,
        WheelOutputMode::PreserveWholeNotches,
    ]);
    s.max_speed_px_s = rng.pick(&[
        None,
        None,
        Some(600.0),
        Some(1000.0),
        Some(4000.0),
        Some(20000.0),
    ]);
    s.high_res_soft_knee_boost = rng.pick(&[0.0, 2.0, 4.0]);
    s.high_res_grab_grace_ms = rng.pick(&[0.0, 0.0, 10.0, 100.0, 500.0]);
    s.screen_span_scale = rng.chance(2);
    s.coast_brake_on_reversal = rng.chance(2);
    s.suspend_v3_motion = rng.chance(8);
    let mut e = EffectiveConfig::from_settings(&s);
    if rng.chance(6) {
        e.instant = true;
    }
    if rng.chance(10) {
        e.speed_scale = rng.pick(&[0.05, 0.35, 2.5, 10.0]);
        e.screen_span_scale = true;
        e.screen_span_factor = rng.pick(&[0.85, 1.35]);
    }
    if rng.chance(25) {
        e.animation_time_ms = rng.pick(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY]);
    }
    e
}

fn random_events(rng: &mut Rng) -> Vec<Ev> {
    let n = 1 + rng.range(12) as usize;
    let mut events = Vec::with_capacity(n);
    let mut t = 0.0;
    let mut sign = if rng.chance(2) { 1.0 } else { -1.0 };
    let mut axis = if rng.chance(4) {
        Axis::Horizontal
    } else {
        Axis::Vertical
    };
    for _ in 0..n {
        if rng.chance(4) {
            sign = -sign;
        }
        if rng.chance(6) {
            axis = if axis == Axis::Vertical {
                Axis::Horizontal
            } else {
                Axis::Vertical
            };
        }
        let mag = rng.pick(&[
            0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 120.0, 240.0, 360.0, 600.0, 1200.0, 5000.0,
        ]);
        let source = rng.pick(&[
            InputSource::Wheel,
            InputSource::Wheel,
            InputSource::HighResWheel,
            InputSource::HighResWheel,
            InputSource::Touchpad,
        ]);
        events.push(Ev {
            at: t,
            delta: sign * mag,
            source,
            axis,
        });
        t += rng.pick(&[
            0.0, 0.0, 1.0, 3.0, 5.0, 8.0, 10.0, 16.0, 25.0, 50.0, 100.0, 220.0, 600.0, 1000.0,
        ]);
    }
    events
}

const DT_CHOICES: &[f64] = &[
    4.0,
    1000.0 / 240.0,
    1000.0 / 120.0,
    1000.0 / 60.0,
    10.0,
    16.0,
    25.0,
    50.0,
    200.0,
];

struct CaseResult {
    violations: Vec<String>,
}

fn run_case(effs: &[EffectiveConfig], events: &[Ev], dt: f64) -> CaseResult {
    let span = events.last().map(|e| e.at).unwrap_or(0.0);
    let max_steps = (((span + 35_000.0) / dt).ceil() as usize + 2000).min(150_000);
    let mut engine = ScrollEngine::new();
    let mut now = 0.0f64;
    let mut ei = 0usize;
    let mut last_sign = [0i8; 2];
    let mut violations = Vec::new();
    let mut drained = false;
    for _ in 0..max_steps {
        now += dt;
        while ei < events.len() && events[ei].at <= now + 1e-9 {
            let ev = events[ei];
            let eff = &effs[ei % effs.len()];
            engine.on_wheel(ev.axis, ev.delta, ev.at, eff, ev.source);
            if ev.delta.abs() >= 1e-9 {
                last_sign[axis_idx(ev.axis)] = if ev.delta >= 0.0 { 1 } else { -1 };
            }
            ei += 1;
        }
        for out in engine.step(dt, now) {
            if out.delta == 0 {
                violations.push(format!("zero delta output at {now:.2}"));
            }
            if out.delta.abs() > MAX_STEP_OUTPUT {
                violations.push(format!("step {} at {now:.2}", out.delta));
            }
            let ax = axis_idx(out.axis);
            let sign = if out.delta > 0 { 1 } else { -1 };
            if last_sign[ax] == 0 || sign != last_sign[ax] {
                violations.push(format!(
                    "direction violation at {now:.2}: emitted {:+} on {:?}, last sign {}",
                    out.delta, out.axis, last_sign[ax]
                ));
            }
        }
        if ei == events.len() && !engine.has_pending() {
            drained = true;
            break;
        }
    }
    if !drained {
        violations.push(format!("did not drain within {max_steps} steps"));
    } else {
        for _ in 0..3 {
            now += dt;
            let out = engine.step(dt, now);
            if !out.is_empty() {
                violations.push(format!("idle output {out:?} at {now:.2}"));
            }
            if engine.has_pending() {
                violations.push(format!("pending re-opened at {now:.2}"));
            }
        }
    }
    CaseResult { violations }
}

#[test]
fn fuzz_direction_invariant_and_drain_single_config() {
    let mut rng = Rng(0xC0FF_EE00_1234_5678);
    for case in 0..120u32 {
        let eff = random_config(&mut rng);
        let events = random_events(&mut rng);
        let dt = rng.pick(DT_CHOICES);
        let result = run_case(std::slice::from_ref(&eff), &events, dt);
        assert!(
            result.violations.is_empty(),
            "case {case} dt={dt} mode={:?} q={} events={events:?}: {:?}",
            eff.engine_mode,
            eff.quantum,
            result.violations
        );
    }
}

#[test]
fn fuzz_direction_invariant_and_drain_multi_config_q_changes() {
    let mut rng = Rng(0x5EED_2026_1200_0001);
    for case in 0..80u32 {
        let mut pool = vec![random_config(&mut rng)];
        if case % 2 == 0 {
            // Bias half the cases toward mid-batch quantum/precision changes
            // (profile switches): Physics q=1 <-> q=12 plus ring q=1 <-> q=12.
            let mut mk_physics = |precision: Precision| {
                let mut s = AppSettings::default();
                s.step_size_px = 144.0;
                s.animation_time_ms = rng.pick(&[220.0, 260.0]);
                s.acceleration_max = rng.pick(&[1.0, 4.0, 10.0]);
                s.motion_options = MotionOptions {
                    precision,
                    physics: true,
                    ..MotionOptions::default()
                };
                EffectiveConfig::from_settings(&s)
            };
            let mut ring_s = AppSettings::default();
            ring_s.step_size_px = 144.0;
            ring_s.animation_time_ms = 220.0;
            ring_s.motion_options = MotionOptions {
                precision: Precision::Unit,
                physics: false,
                ..MotionOptions::default()
            };
            ring_s.easing_mode = EasingMode::Pulse;
            let mut ring_12 = ring_s.clone();
            ring_12.motion_options.precision = Precision::Legacy;
            pool = vec![
                mk_physics(Precision::Unit),
                mk_physics(Precision::Twelve),
                EffectiveConfig::from_settings(&ring_s),
                EffectiveConfig::from_settings(&ring_12),
            ];
        } else if rng.chance(2) {
            pool.push(random_config(&mut rng));
            pool.push(random_config(&mut rng));
        }
        let events = random_events(&mut rng);
        let dt = rng.pick(DT_CHOICES);
        let result = run_case(&pool, &events, dt);
        assert!(
            result.violations.is_empty(),
            "case {case} dt={dt} events={events:?} pool={:?}: {:?}",
            pool.iter()
                .map(|e| (e.engine_mode, e.quantum, e.instant))
                .collect::<Vec<_>>(),
            result.violations
        );
    }
}

#[test]
fn property_cap_and_reversal_direction_and_drain() {
    let dt = 1000.0 / 120.0;
    let configs: Vec<(&str, EffectiveConfig)> = {
        let mut legacy = AppSettings::default();
        legacy.animation_time_ms = 220.0;
        legacy.motion_options = MotionOptions {
            precision: Precision::Unit,
            physics: false,
            ..MotionOptions::default()
        };
        let mut pulse = legacy.clone();
        pulse.easing_mode = EasingMode::Pulse;
        let physics = AppSettings::default();
        let mut whole = AppSettings::default();
        whole.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
        vec![
            ("legacy", EffectiveConfig::from_settings(&legacy)),
            ("pulse", EffectiveConfig::from_settings(&pulse)),
            ("physics", EffectiveConfig::from_settings(&physics)),
            ("whole", EffectiveConfig::from_settings(&whole)),
        ]
    };

    for (name, base) in &configs {
        for cap in [600.0, 1000.0, 4000.0, 20000.0] {
            for coast in [false, true] {
                for gap in [0.0, 16.0, 200.0] {
                    let mut eff = base.clone();
                    eff.max_speed_px_s = Some(cap);
                    eff.coast_brake_on_reversal = coast;
                    let mut events: Vec<Ev> = (0..60)
                        .map(|i| Ev {
                            at: i as f64 * 10.0,
                            delta: 120.0,
                            source: InputSource::Wheel,
                            axis: Axis::Vertical,
                        })
                        .collect();
                    let reverse_at = 600.0 + gap;
                    events.push(Ev {
                        at: reverse_at,
                        delta: -120.0,
                        source: InputSource::Wheel,
                        axis: Axis::Vertical,
                    });
                    let result = run_case(std::slice::from_ref(&eff), &events, dt);
                    assert!(
                        result.violations.is_empty(),
                        "{name} cap={cap} coast={coast} gap={gap}: {:?}",
                        result.violations
                    );
                }
            }
        }
    }
}

#[test]
fn property_tiny_reverse_does_not_leave_phantom_or_drop_reversal() {
    let dt = 1000.0 / 120.0;
    // (label, effective for the tiny event, expected reverse total)
    let cases: Vec<(&str, EffectiveConfig, i32)> = {
        let mut q12 = AppSettings::default();
        q12.step_size_px = 144.0;
        q12.animation_time_ms = 220.0;
        q12.motion_options = MotionOptions {
            precision: Precision::Legacy,
            physics: false,
            ..MotionOptions::default()
        };
        let mut q1 = q12.clone();
        q1.motion_options.precision = Precision::Unit;
        q1.acceleration_max = 1.0;
        let mut q1_eff = EffectiveConfig::from_settings(&q1);
        q1_eff.speed_scale = 0.35;
        let mut q12_pulse = q12.clone();
        q12_pulse.easing_mode = EasingMode::Pulse;
        let mut q1_pulse = q1.clone();
        q1_pulse.easing_mode = EasingMode::Pulse;
        let mut q1_pulse_eff = EffectiveConfig::from_settings(&q1_pulse);
        q1_pulse_eff.speed_scale = 0.35;
        vec![
            ("q12-legacy", EffectiveConfig::from_settings(&q12), 144),
            ("q12-pulse", EffectiveConfig::from_settings(&q12_pulse), 144),
            ("q1-legacy", q1_eff.clone(), 144),
            ("q1-pulse", q1_pulse_eff, 144),
        ]
    };
    let reverse_source = [InputSource::Wheel, InputSource::HighResWheel];
    for (label, tiny_eff, expected) in &cases {
        for coast in [false, true] {
            for gap in [0.0, 100.0, 200.0] {
                for delta in [-1.0, 1.0] {
                    for source in reverse_source {
                        let mut tiny_cfg = tiny_eff.clone();
                        tiny_cfg.coast_brake_on_reversal = coast;
                        let mut reverse_cfg = tiny_cfg.clone();
                        reverse_cfg.speed_scale = 1.0;
                        let mut engine = ScrollEngine::new();
                        engine.on_wheel(
                            Axis::Vertical,
                            delta,
                            0.0,
                            &tiny_cfg,
                            InputSource::HighResWheel,
                        );
                        // A sub-quantum tiny event must not create pending or
                        // output of its own.
                        assert!(
                            !engine.has_pending(),
                            "{label} coast={coast} delta={delta}: tiny event armed pending"
                        );
                        let mut now = 0.0;
                        while now < gap {
                            now += dt;
                            assert!(
                                engine.step(dt, now).is_empty(),
                                "{label}: phantom output before reverse"
                            );
                        }
                        let reverse_delta = -delta * 120.0;
                        engine.on_wheel(Axis::Vertical, reverse_delta, now, &reverse_cfg, source);
                        let mut rows = Vec::new();
                        for _ in 0..1200 {
                            now += dt;
                            for out in engine.step(dt, now) {
                                rows.push(out.delta);
                            }
                            if !engine.has_pending() {
                                break;
                            }
                        }
                        assert!(!engine.has_pending(), "{label}: reverse pending");
                        let sign = if reverse_delta > 0.0 { 1 } else { -1 };
                        assert!(
                            rows.iter().all(|&d| d.signum() == sign),
                            "{label} coast={coast} gap={gap} delta={delta}: wrong direction rows={rows:?}"
                        );
                        assert_eq!(
                            rows.iter().sum::<i32>(),
                            sign * expected,
                            "{label} coast={coast} gap={gap} delta={delta} source={source:?}: reverse total rows={rows:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn property_q_change_mid_batch_drains_in_direction() {
    let dt_choices = [4.0, 1000.0 / 120.0, 1000.0 / 60.0, 25.0];
    let precisions = [Precision::Unit, Precision::Legacy, Precision::Twelve];
    for &dt in &dt_choices {
        for (i, &a) in precisions.iter().enumerate() {
            for &b in &precisions[i..] {
                if a == b {
                    continue;
                }
                for physics in [false, true] {
                    let mk = |precision: Precision| {
                        let mut s = AppSettings::default();
                        s.step_size_px = 144.0;
                        s.animation_time_ms = 260.0;
                        s.acceleration_max = 4.0;
                        s.motion_options = MotionOptions {
                            precision,
                            physics,
                            adaptive: false,
                            ..MotionOptions::default()
                        };
                        if !physics {
                            s.easing_mode = EasingMode::Pulse;
                        }
                        EffectiveConfig::from_settings(&s)
                    };
                    let ea = mk(a);
                    let eb = mk(b);
                    let events: Vec<Ev> = (0..10)
                        .map(|k| Ev {
                            at: k as f64 * 40.0,
                            delta: -120.0,
                            source: InputSource::Wheel,
                            axis: Axis::Vertical,
                        })
                        .collect();
                    let result = run_case(&[ea.clone(), eb.clone()], &events, dt);
                    assert!(
                        result.violations.is_empty(),
                        "dt={dt} a={a:?} b={b:?} physics={physics}: {:?}",
                        result.violations
                    );
                }
            }
        }
    }
}
