use super::*;
use crate::routing::EffectiveConfig;
use crate::settings::{AppSettings, MotionOptions, Precision, WheelOutputMode};

fn effective(settings: &AppSettings) -> EffectiveConfig {
    // The single resolved representation: mode/V3/whole-notch/quantum are
    // derived once from settings (`from_settings`) instead of re-derived
    // by each test.
    EffectiveConfig::from_settings(settings)
}

/// Run a single-axis scenario with an explicit effective config. Returns
/// `(emitted rows (time, delta), total, pending)`.
fn run_events(
    eff: &EffectiveConfig,
    events: &[(f64, f64)], // (at_ms, delta)
    dt: f64,
    max_steps: usize,
) -> (Vec<(f64, i32)>, i32, bool) {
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
                eff,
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
    (emitted, total, engine.has_pending())
}

fn run(
    settings: &AppSettings,
    events: &[(f64, f64)],
    dt: f64,
    max_steps: usize,
) -> (Vec<(f64, i32)>, i32) {
    let eff = effective(settings);
    let (emitted, total, _) = run_events(&eff, events, dt, max_steps);
    (emitted, total)
}

/// Run a single-axis scenario with an explicit effective config. Returns
/// `(rows (time, delta), total, pending)`.
fn run_eff(
    eff: &EffectiveConfig,
    events: &[(f64, f64)],
    dt: f64,
    max_steps: usize,
) -> (Vec<(f64, i32)>, i32, bool) {
    run_events(eff, events, dt, max_steps)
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
        -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -4, -4, -3, -2, -2, -2, -1, -2, -1,
        -1, -1, -1,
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
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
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
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let eff = effective(&s);
    let mut engine = ScrollEngine::new();
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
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
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
    engine.step(8.0, 8.0);
    assert!(engine.has_pending());
    engine.reset();
    assert!(!engine.has_pending());
    assert!(engine.step(8.0, 16.0).is_empty());
}

// -----------------------------------------------------------------------
// Regression tests for the core-audit engine fixes (task-2).
// -----------------------------------------------------------------------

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
        // Resolve the quantum through the single settings-level resolver
        // instead of overriding `eff.quantum` after resolution.
        match q {
            12 => s.motion_options.precision = Precision::Twelve,
            120 => s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches,
            _ => {}
        }
        let eff = effective(&s);
        let mut engine = ScrollEngine::new();
        engine.on_wheel(Axis::Vertical, delta, 0.0, &eff, source);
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
                -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -24, -23,
                -20, -17, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1, -1, -1, -1,
            ],
        ),
        (
            102.0,
            -336,
            &[
                -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -23, -24,
                -20, -16, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1, -1, -1, -1,
            ],
        ),
        (
            103.0,
            -334,
            &[
                -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -17, -20, -23, -23,
                -20, -16, -14, -11, -9, -8, -6, -6, -4, -3, -3, -2, -2, -2, -1, -1, -1, -1, -1,
            ],
        ),
        (
            104.0,
            -333,
            &[
                -3, -7, -10, -13, -16, -16, -14, -12, -9, -8, -6, -6, -7, -13, -16, -21, -22, -24,
                -20, -16, -13, -11, -10, -7, -7, -5, -4, -3, -3, -2, -2, -2, -1, -1, -1, -1, -1,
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
            -19, -18, -19, -18, -18, -18, -17, -15, -15, -13, -13, -12, -12, -10, -10, -9, -9, -7,
            -7, -6, -6, -4, -4, -3, -3, -1, -1, -1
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
    let eff = effective(&s);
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
    s.motion_options.precision = Precision::Twelve;
    let eff = effective(&s);
    let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], 1000.0 / 120.0, 400);
    assert!(!pending, "ring cap drain stalled: rows={rows:?}");
    assert_eq!(total, -96);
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
            -5, -5, -6, -5, -6, -5, -5, -6, -5, -6, -5, -6, -5, -5, -6, -5, -6, -5, -5, -6, -5, -6,
            -5, -6, -5, -5, -3, -1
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
    legacy.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut physics = AppSettings::default();
    physics.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let make_eff = |s: &AppSettings, cap: Option<f64>| -> EffectiveConfig {
        let mut eff = effective(s);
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
        let (rows, total, pending) = run_eff(&make_eff(s, Some(2000.0)), &[(0.0, -120.0)], dt, 400);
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
        let (_, uncapped_total, uncapped_pending) = run_eff(&make_eff(s, None), &events, dt, 4000);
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
        let eff = effective(&s);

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
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
    assert_eq!(deltas(&mut engine, 0.0, 0.0), vec![-1]);
    assert_eq!(deltas(&mut engine, 0.0, 0.0), Vec::<i32>::new());
    assert_eq!(deltas(&mut engine, dt, dt), vec![-9]);
    assert_eq!(deltas(&mut engine, dt, 2.0 * dt), vec![-9]);

    // dt=1 ms sequence for the same state (oracle: -2,-1,-1,-1,-1,-1).
    let mut engine = ScrollEngine::new();
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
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
        engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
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
        let eff = effective(&settings);
        let mut engine = ScrollEngine::new();
        engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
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

// -----------------------------------------------------------------------
// Deterministic pending/drain fuzz across modes (no external deps).
// -----------------------------------------------------------------------

#[test]
fn seeded_pending_drain_fuzz_across_modes() {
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
    }

    fn fuzz_settings(mode: u8, cap: Option<f64>) -> AppSettings {
        let mut s = AppSettings::default();
        s.max_speed_px_s = cap;
        match mode {
            // Legacy q=12.
            0 => {
                s.motion_options = MotionOptions {
                    precision: Precision::Legacy,
                    ..MotionOptions::default()
                };
            }
            // Pulse + Fine (V3).
            1 => {
                s.motion_options = MotionOptions {
                    precision: Precision::Unit,
                    ..MotionOptions::default()
                };
                s.easing_mode = EasingMode::Pulse;
            }
            // Physics + Fine (default).
            2 => {}
            // Adaptive + Fine + Pulse.
            3 => {
                s.motion_options = MotionOptions {
                    precision: Precision::Unit,
                    adaptive: true,
                    ..MotionOptions::default()
                };
                s.easing_mode = EasingMode::Pulse;
            }
            // Whole-notch compatibility output.
            4 => {
                s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
            }
            // Legacy detent-cadence estimator.
            5 => {
                s.motion_options = MotionOptions {
                    precision: Precision::Unit,
                    detent_cadence: true,
                    ..MotionOptions::default()
                };
            }
            // Physics + Twelve precision.
            _ => {
                s.motion_options = MotionOptions {
                    precision: Precision::Twelve,
                    physics: true,
                    ..MotionOptions::default()
                };
            }
        }
        s
    }

    let dt_choices = [1000.0 / 120.0, 1000.0 / 60.0, 7.0, 16.0, 25.0];
    let cap_choices = [None, Some(600.0), Some(1000.0), Some(4000.0)];
    let mut rng = Rng(0x5EED_5C20_0011);
    for case in 0..60u32 {
        let mode = (case % 7) as u8;
        let cap = cap_choices[rng.range(cap_choices.len() as u64) as usize];
        let s = fuzz_settings(mode, cap);
        let eff = effective(&s);
        let n_events = 2 + rng.range(6) as usize;
        let mut events: Vec<(f64, f64)> = Vec::new();
        let mut t = 0.0;
        let mut sign = if rng.range(2) == 0 { 1.0 } else { -1.0 };
        for _ in 0..n_events {
            if rng.range(5) == 0 {
                sign = -sign;
            }
            let magnitude = 1.0 + rng.range(360) as f64;
            events.push((t, sign * magnitude));
            t += rng.range(81) as f64;
        }
        let dt = dt_choices[rng.range(dt_choices.len() as u64) as usize];
        let mut engine = ScrollEngine::new();
        let mut emitted: i64 = 0;
        let mut ei = 0usize;
        let mut now = 0.0f64;
        let mut drained_at = None;
        for step in 0..5000 {
            now += dt;
            while ei < events.len() && events[ei].0 <= now + 1e-9 {
                engine.on_wheel(
                    Axis::Vertical,
                    events[ei].1,
                    events[ei].0,
                    &eff,
                    InputSource::Wheel,
                );
                ei += 1;
            }
            for out in engine.step(dt, now) {
                emitted += out.delta as i64;
            }
            if ei == events.len() && !engine.has_pending() {
                drained_at = Some(step);
                break;
            }
        }
        assert!(
            drained_at.is_some(),
            "case {case} mode={mode} cap={cap:?} dt={dt} events={events:?}: pending after 5000 steps"
        );
        // Drained means permanently idle: further steps emit nothing.
        let before = emitted;
        for _ in 0..3 {
            now += dt;
            for out in engine.step(dt, now) {
                emitted += out.delta as i64;
            }
        }
        assert_eq!(emitted, before, "case {case}: emitted after drain");
        assert!(!engine.has_pending(), "case {case}: pending after drain");
        assert!(emitted != 0, "case {case}: no output for nonzero events");
        assert!(
            emitted.abs() <= 50_000,
            "case {case}: runaway total {emitted}"
        );
    }
}
