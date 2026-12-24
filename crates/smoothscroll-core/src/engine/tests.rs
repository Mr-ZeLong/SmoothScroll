// Unit tests for the motion engine. Golden-vector integration tests live in
// `tests/oracle_vectors.rs` and `tests/oracle_highres_vectors.rs`.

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

/// Run a scenario whose per-event effective config / input source can change
/// mid-batch (per-app profile switches, reduce-motion flipping to instant,
/// Adaptive Pulse -> HighRes follow-up).
fn run_mixed_events(
    effs: &[&EffectiveConfig],
    sources: &[InputSource],
    events: &[(f64, f64)],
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
            let eff = effs[ei.min(effs.len() - 1)];
            let source = sources.get(ei).cloned().unwrap_or(InputSource::Wheel);
            engine.on_wheel(Axis::Vertical, events[ei].1, events[ei].0, eff, source);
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

/// Same-direction, positive input must emit only positive rows, clear
/// `has_pending`, and never emit past the final total (a peak above the total
/// means output later retracted with negative rows).
fn assert_no_overshoot_or_retract(rows: &[(f64, i32)], total: i32, pending: bool, label: &str) {
    assert!(!pending, "{label}: pending should clear; rows={rows:?}");
    let mut cum = 0i32;
    let mut peak = 0i32;
    for (t, d) in rows {
        assert!(
            *d >= 0,
            "{label}: backward step {d} at {t:.1} ms; rows={rows:?}"
        );
        cum += *d;
        peak = peak.max(cum);
    }
    assert_eq!(cum, total, "{label}: rows sum vs total");
    assert_eq!(
        peak, total,
        "{label}: peak {peak} overshot final total {total} (later retraction); rows={rows:?}"
    );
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
fn mixed_mode_switches_preserve_travel_without_retraction() {
    // Per-app profiles may change the engine mode between wheel events while
    // a batch is in flight. Every same-direction follow-up must keep the
    // pending travel, stay monotonic and never retract.
    let physics = effective(&AppSettings::default());
    let mut pulse_s = default_settings();
    pulse_s.motion_options.precision = Precision::Unit;
    pulse_s.easing_mode = EasingMode::Pulse;
    let pulse = effective(&pulse_s);
    let legacy = effective(&default_settings());
    let mut whole_s = default_settings();
    whole_s.motion_options.precision = Precision::Unit;
    whole_s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let whole = effective(&whole_s);
    let mut adaptive_s = default_settings();
    adaptive_s.motion_options.precision = Precision::Unit;
    adaptive_s.motion_options.adaptive = true;
    adaptive_s.easing_mode = EasingMode::Pulse;
    let adaptive = effective(&adaptive_s);
    let mut instant = effective(&AppSettings::default());
    instant.instant = true;

    let dt = 1000.0 / 120.0;
    let events = [(0.0, 120.0), (30.0, 120.0)];
    let cases: Vec<(&str, Vec<&EffectiveConfig>, Vec<InputSource>, i32)> = vec![
        (
            "physics->pulse",
            vec![&physics, &pulse],
            vec![InputSource::Wheel, InputSource::Wheel],
            250,
        ),
        (
            "physics->legacy",
            vec![&physics, &legacy],
            vec![InputSource::Wheel, InputSource::Wheel],
            250,
        ),
        (
            "physics->whole-notch",
            vec![&physics, &whole],
            vec![InputSource::Wheel, InputSource::Wheel],
            240,
        ),
        (
            "physics->instant",
            vec![&physics, &instant],
            vec![InputSource::Wheel, InputSource::Wheel],
            250,
        ),
        (
            "legacy->physics",
            vec![&legacy, &physics],
            vec![InputSource::Wheel, InputSource::Wheel],
            250,
        ),
        (
            "adaptive wheel->highres",
            vec![&adaptive, &adaptive],
            vec![InputSource::Wheel, InputSource::HighResWheel],
            250,
        ),
    ];
    for (label, effs, sources, min_total) in cases {
        let (rows, total, pending) = run_mixed_events(&effs, &sources, &events, dt, 600);
        assert_no_overshoot_or_retract(&rows, total, pending, label);
        assert!(
            total >= min_total,
            "{label}: pending travel was dropped; total={total}, rows={rows:?}"
        );
    }
}

#[test]
fn ring_drain_follow_up_does_not_overshoot_or_retract() {
    // A same-direction follow-up landing while a cap-limited ring batch is
    // still draining used to reuse a stale `legacy_residual`: emitted peaked
    // far above the final total and then stepped backward.
    let dt = 1000.0 / 120.0;

    // Legacy Fine, T=50 ms: 3600@0 + 120@50 ms (peak used to be +816 then a
    // −816 rewind).
    let mut s = default_settings();
    s.motion_options.precision = Precision::Unit;
    s.animation_time_ms = 50.0;
    let eff = effective(&s);
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 3600.0), (50.0, 120.0)], dt, 600);
    assert_no_overshoot_or_retract(&rows, total, pending, "legacy fine T=50 follow-up");

    // Oracle-tested configuration (Linear, T=220, 12-unit): 12000@0 plus a
    // follow-up just after the segment finishes (t=225 / 241.7 ms).
    let mut s = default_settings();
    s.motion_options.precision = Precision::Unit;
    s.easing_mode = EasingMode::Linear;
    let eff = effective(&s);
    for at in [225.0, 241.7] {
        let (rows, total, pending) = run_eff(&eff, &[(0.0, 12000.0), (at, 120.0)], dt, 2000);
        assert_no_overshoot_or_retract(
            &rows,
            total,
            pending,
            &format!("linear T=220 follow-up at {at} ms"),
        );
    }
}

#[test]
fn extreme_sanitized_settings_bound_queued_target_and_clear_pending() {
    // Max sanitized multipliers (step 500, accel 20, speed 50, quick x10,
    // device x5, screen span 1.35) used to queue millions of units: output
    // finished in seconds while `has_pending()` stayed true for minutes and
    // kept the DwmFlush pacer running. The per-axis pending limit now bounds
    // the queued target for every input source, not only high-res rolling.
    let mut s = AppSettings::default(); // Physics + Fine
    s.step_size_px = 500.0;
    s.acceleration_max = 20.0;
    s.max_velocity = 50.0;
    let mut eff = effective(&s);
    eff.speed_scale = 50.0 * 1.35;
    eff.screen_span_scale = true;
    eff.screen_span_factor = 1.35;
    let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 20.0, 120.0)).collect();
    let (rows, total, pending) = run_eff(&eff, &events, 1000.0 / 120.0, 1200);
    assert!(
        !pending,
        "pending must clear within 10 s; total={total} rows={rows:?}"
    );
    assert!(
        total <= 30_000,
        "queued target was not bounded; total={total} rows={rows:?}"
    );
    assert!(rows.iter().all(|r| r.1 >= 0), "backward step in {rows:?}");
}

#[test]
fn whole_notch_grace_drain_does_not_overshoot() {
    // Whole-notch (q=120) high-res grace drain (300 units -> flush 240) could
    // emit past the batch target and step backward. Same-direction high-res
    // input must stay monotonic and clear pending.
    let mut s = default_settings();
    s.motion_options.precision = Precision::Unit;
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    s.high_res_grab_grace_ms = 100.0;
    let eff = effective(&s);
    let events = [(0.0, 600.0)];
    let sources = [InputSource::HighResWheel];
    let (rows, total, pending) = run_mixed_events(&[&eff], &sources, &events, 1000.0 / 120.0, 2000);
    assert_no_overshoot_or_retract(&rows, total, pending, "whole-notch grace drain");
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

// -----------------------------------------------------------------------
// Performance Batch C: bounded ring-mode `segments` growth (prefix
// compaction of finished, inert segments) without changing observable output.
// -----------------------------------------------------------------------

#[test]
fn long_rolling_ring_bursts_keep_segments_bounded() {
    let dt = 1000.0 / 120.0;

    // Case 1: Legacy q=12 rolling notches every 50 ms for 10 s (200 events).
    // Before prefix compaction this grew `segments` to one entry per event
    // (~200); the in-flight window is only T/interval + 1 = ~5 segments, so
    // the list must stay bounded (and never reallocate past a tiny capacity).
    let legacy = default_settings(); // Legacy q=12, QuinticOut, T=220, am=10
    let eff = effective(&legacy);
    let n = 200usize;
    let events: Vec<(f64, f64)> = (0..n).map(|i| (i as f64 * 50.0, -120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut max_len = 0usize;
    let mut max_cap = 0usize;
    let mut pending_gap = false;
    let mut drained = false;
    for _ in 0..2400 {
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
        if ei > 0 && ei < events.len() && !engine.has_pending() {
            pending_gap = true;
        }
        for out in engine.step(dt, now) {
            total += out.delta as i64;
            assert!(out.delta < 0, "legacy rolling emitted {out:?} at {now}");
            assert!(out.delta.abs() <= MAX_STEP_OUTPUT);
        }
        let st = &engine.axes[0];
        max_len = max_len.max(st.segments.len());
        max_cap = max_cap.max(st.segments.capacity());
        assert!(
            st.segments.len() <= 8,
            "legacy burst segments len {} at {now} (event {ei}/{n})",
            st.segments.len()
        );
        assert!(
            st.segments.capacity() <= 16,
            "legacy burst segments capacity {} at {now}",
            st.segments.capacity()
        );
        if ei == events.len() && !engine.has_pending() {
            drained = true;
            break;
        }
    }
    assert!(drained, "legacy rolling burst did not drain");
    assert!(
        !pending_gap,
        "rolling burst had an idle gap between events (test must be uninterrupted)"
    );
    assert!(
        max_len >= 3,
        "expected overlapping segments in a rolling burst, max len {max_len}"
    );
    let st = &engine.axes[0];
    assert!(st.segments.is_empty());
    assert!(st.phys.is_none());
    assert_eq!(st.emitted, total);
    assert_eq!(st.emitted, st.final_target);
    assert_eq!(st.base, st.emitted);
    assert_eq!(st.batch_magnitude, 0.0);
    assert_eq!(st.legacy_residual, 0.0);
    assert_eq!(st.cap_carry, 0.0);

    // Case 2: long high-resolution rolling burst (Pulse + Fine, Legacy ring,
    // 160 HighResWheel events every 25 ms = 4 s). The soft-knee boost is 0 so
    // the ring law is shared with case 1; the in-flight window is ~10
    // segments. `capacity()` is tracked too to show the backing Vec never
    // grows with the event count.
    let mut pulse = default_settings();
    pulse.easing_mode = EasingMode::Pulse;
    pulse.motion_options.precision = Precision::Unit;
    let eff_hr = effective(&pulse);
    let n_hr = 160usize;
    let events_hr: Vec<(f64, f64)> = (0..n_hr).map(|i| (i as f64 * 25.0, -120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut max_len = 0usize;
    let mut max_cap = 0usize;
    let mut pending_gap = false;
    let mut drained = false;
    for _ in 0..2400 {
        now += dt;
        while ei < events_hr.len() && events_hr[ei].0 <= now + 1e-9 {
            engine.on_wheel(
                Axis::Vertical,
                events_hr[ei].1,
                events_hr[ei].0,
                &eff_hr,
                InputSource::HighResWheel,
            );
            ei += 1;
        }
        if ei > 0 && ei < events_hr.len() && !engine.has_pending() {
            pending_gap = true;
        }
        for out in engine.step(dt, now) {
            total += out.delta as i64;
            assert!(out.delta < 0, "high-res rolling emitted {out:?} at {now}");
            assert!(out.delta.abs() <= MAX_STEP_OUTPUT);
        }
        let st = &engine.axes[0];
        max_len = max_len.max(st.segments.len());
        max_cap = max_cap.max(st.segments.capacity());
        assert!(
            st.segments.len() <= 12,
            "high-res burst segments len {} at {now} (event {ei}/{n_hr})",
            st.segments.len()
        );
        assert!(
            st.segments.capacity() <= 16,
            "high-res burst segments capacity {} at {now}",
            st.segments.capacity()
        );
        if ei == events_hr.len() && !engine.has_pending() {
            drained = true;
            break;
        }
    }
    assert!(drained, "high-res rolling burst did not drain");
    assert!(
        !pending_gap,
        "high-res burst had an idle gap between events (test must be uninterrupted)"
    );
    assert!(
        max_len >= 6,
        "expected overlapping segments in a 25 ms high-res burst, max len {max_len}"
    );
    let st = &engine.axes[0];
    assert!(st.segments.is_empty());
    assert!(st.phys.is_none());
    assert_eq!(st.emitted, total);
    assert_eq!(st.emitted, st.final_target);
    assert_eq!(st.base, st.emitted);
    assert_eq!(st.batch_magnitude, 0.0);
    assert_eq!(st.legacy_residual, 0.0);
    assert_eq!(st.cap_carry, 0.0);
}

/// Reference "naive accumulator" for the restricted ring configuration used by
/// [`ring_pruning_matches_naive_accumulator`]: Legacy + Fine (q=1), Linear
/// easing, `acceleration_max = 1.0` (which neutralises the legacy velocity
/// term: `extra = (1 - 1) * factor^2 == 0`), 144 px/notch, T=220 ms, no cap,
/// no coast brake, Wheel source. It keeps every segment forever and applies
/// the documented additive-segment law and quantizer residual directly; it
/// shares no pruning/compaction code with `AxisState`.
struct NaiveLegacyRing {
    segs: Vec<NaiveSegment>,
    base: i64,
    sign: f64,
    magnitude: f64,
    residual: f64,
    emitted: i64,
    final_target: i64,
}

struct NaiveSegment {
    elapsed: f64,
    rem: f64,
    e_prev: f64,
    sign: f64,
}

impl NaiveLegacyRing {
    const STEP_PX: f64 = 144.0;
    const DURATION_MS: f64 = 220.0;

    fn new() -> Self {
        Self {
            segs: Vec::new(),
            base: 0,
            sign: 0.0,
            magnitude: 0.0,
            residual: 0.0,
            emitted: 0,
            final_target: 0,
        }
    }

    fn has_pending(&self) -> bool {
        !self.segs.is_empty() || self.emitted != self.final_target
    }

    fn reset(&mut self) {
        self.segs.clear();
        self.residual = 0.0;
        self.base = self.emitted;
        self.sign = 0.0;
        self.magnitude = 0.0;
        self.final_target = self.emitted;
    }

    fn flush(magnitude: f64) -> i64 {
        // q=1: round-half-down to the unit quantum.
        (magnitude - 0.5).ceil().max(0.0) as i64
    }

    fn on_event(&mut self, delta: f64) {
        let dir = if delta >= 0.0 { 1.0 } else { -1.0 };
        let active_dir = self
            .segs
            .iter()
            .rev()
            .find(|s| (s.elapsed / Self::DURATION_MS).clamp(0.0, 1.0) < 1.0)
            .map(|s| s.sign)
            .unwrap_or(0.0);
        let has_active = active_dir != 0.0;
        if has_active && active_dir != dir {
            // Opposite-direction event while travel is pending cancels the
            // remainder and starts a fresh batch from the current position.
            self.reset();
        } else if !self.segs.is_empty() && !has_active && self.emitted == self.final_target {
            self.reset();
        }
        let distance = Self::STEP_PX * delta.abs() / WHEEL_DETENT;
        let batch_empty = self.segs.is_empty();
        let rem_init = if batch_empty {
            (distance - 1.0).max(0.0)
        } else {
            distance
        };
        if batch_empty {
            self.base = self.emitted;
            self.sign = dir;
            self.magnitude = 0.0;
            self.residual = dir;
        }
        self.magnitude += distance;
        self.segs.push(NaiveSegment {
            elapsed: 0.0,
            rem: rem_init,
            e_prev: 0.0,
            sign: dir,
        });
        self.final_target = self.base + self.sign as i64 * Self::flush(self.magnitude);
    }

    fn step(&mut self, dt: f64) -> Option<i32> {
        if self.segs.is_empty() {
            if self.emitted != self.final_target {
                let remaining = self.final_target - self.emitted;
                let out = remaining.clamp(-(MAX_STEP_OUTPUT as i64), MAX_STEP_OUTPUT as i64) as i32;
                self.emitted += out as i64;
                return if out != 0 { Some(out) } else { None };
            }
            return None;
        }
        for seg in &mut self.segs {
            seg.elapsed += dt;
        }
        let mut all_finished = true;
        let mut legacy_delta = 0.0_f64;
        for seg in &mut self.segs {
            let p = (seg.elapsed / Self::DURATION_MS).clamp(0.0, 1.0);
            // Linear easing: e_new == p (the engine calls ease(Linear, p, ..)).
            let e_new = p;
            let one_minus_old = 1.0 - seg.e_prev;
            let delta = if one_minus_old > 1e-12 {
                (e_new - seg.e_prev) * seg.rem / one_minus_old
            } else {
                seg.rem
            };
            seg.rem -= delta;
            seg.e_prev = e_new;
            legacy_delta += seg.sign * delta;
            if p < 1.0 {
                all_finished = false;
            }
        }
        let target_total = if all_finished {
            self.final_target
        } else {
            let l30 = legacy_delta + self.residual;
            let n = l30.trunc();
            self.residual = l30 - n;
            self.emitted + n as i64
        };
        let want = target_total - self.emitted;
        let want_out = if want >= 0 {
            want.min(MAX_STEP_OUTPUT as i64)
        } else {
            want.max(-(MAX_STEP_OUTPUT as i64))
        };
        if want_out == 0 {
            if all_finished && self.emitted == self.final_target {
                self.reset();
            }
            return None;
        }
        if want_out != want {
            self.residual += (want - want_out) as f64;
        }
        self.emitted += want_out;
        if all_finished && self.emitted == self.final_target {
            self.reset();
        }
        Some(want_out as i32)
    }
}

fn run_naive_legacy_linear(
    events: &[(f64, f64)],
    dt: f64,
    max_steps: usize,
) -> (Vec<(f64, i32)>, i32, bool) {
    let mut ring = NaiveLegacyRing::new();
    let mut rows: Vec<(f64, i32)> = Vec::new();
    let mut total = 0i32;
    let mut ei = 0usize;
    let mut now = 0.0;
    for _ in 0..max_steps {
        now += dt;
        while ei < events.len() && events[ei].0 <= now + 1e-9 {
            ring.on_event(events[ei].1);
            ei += 1;
        }
        if let Some(delta) = ring.step(dt) {
            total += delta;
            rows.push((now, delta));
        }
        if ei == events.len() && !ring.has_pending() {
            break;
        }
    }
    (rows, total, ring.has_pending())
}

#[test]
fn ring_pruning_matches_naive_accumulator() {
    // Mixed rolling / reversal sequence: additive rolling bursts in both
    // directions, a reversal while travel is active (cancels the remainder),
    // a reversal after the previous batch has settled, and long pauses.
    let mut s = default_settings(); // Legacy, 144 px, T=220, mv=20, tail=5
    s.easing_mode = EasingMode::Linear;
    s.motion_options.precision = Precision::Unit; // q=1
    s.acceleration_max = 1.0; // neutralise the legacy velocity term
    s.coast_brake_on_reversal = false;
    let eff = effective(&s);
    assert!(!eff.output.physics_like);
    assert!(!eff.output.skip_legacy_accel);
    assert_eq!(eff.quantum, 1);
    assert!(!eff.instant);
    #[allow(clippy::type_complexity)]
    let events: Vec<(f64, f64)> = vec![
        (0.0, -120.0),
        (16.0, -120.0),
        (32.0, -120.0),
        (48.0, -120.0), // rolling down: four overlapping segments
        (64.0, 120.0),  // reversal while active -> cancel remainder
        (80.0, 120.0),
        (96.0, 240.0),   // rolling up
        (400.0, -120.0), // settled pause, then rolling down
        (420.0, -120.0),
        (440.0, -120.0),
        (460.0, 120.0), // reversal while active
        (476.0, 120.0),
        (900.0, -240.0), // late rolling burst
        (916.0, -120.0),
        (932.0, -120.0),
        (1300.0, 120.0), // reversal after the previous batch settled
        (1316.0, 120.0),
        (1332.0, 240.0),
    ];
    let dt = 1000.0 / 120.0;
    let max_steps = 400usize;

    // Run the pruned engine with the same event/step schedule as the naive
    // reference, collecting rows and checking the segment list stays bounded.
    let mut engine = ScrollEngine::new();
    let mut rows: Vec<(f64, i32)> = Vec::new();
    let mut total = 0i32;
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut max_len = 0usize;
    for _ in 0..max_steps {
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
            total += out.delta;
            rows.push((now, out.delta));
        }
        max_len = max_len.max(engine.axes[0].segments.len());
        if ei == events.len() && !engine.has_pending() {
            break;
        }
    }
    let (naive_rows, naive_total, naive_pending) = run_naive_legacy_linear(&events, dt, max_steps);

    assert!(!engine.has_pending(), "pruned engine still pending");
    assert!(!naive_pending, "naive reference still pending");
    assert_eq!(total, naive_total, "totals differ from naive accumulator");
    assert_eq!(
        rows, naive_rows,
        "row-by-row output differs from naive accumulator"
    );
    // The batch actually reset on the active reversals: both directions
    // appear in the output and the sequence ends at a settled 0-net batch
    // boundary (the final up burst sits after the down burst was cancelled).
    assert!(rows.iter().any(|r| r.1 < 0));
    assert!(rows.iter().any(|r| r.1 > 0));
    // Segment growth is bounded by the overlap window (4 same-frame-ish
    // rolling events + prefix/placeholder), not by the 18 events.
    assert!(
        max_len <= 8,
        "mixed rolling/reversal max segments {max_len}"
    );
    let st = &engine.axes[0];
    assert!(st.segments.is_empty());
    assert!(st.phys.is_none());
    assert_eq!(st.emitted, total as i64);
    assert_eq!(st.emitted, st.final_target);
    assert_eq!(st.base, st.emitted);
    assert_eq!(st.batch_magnitude, 0.0);
    assert_eq!(st.legacy_residual, 0.0);
    assert_eq!(st.cap_carry, 0.0);

    // Sanity: a second, independent run of the reference on the same inputs
    // is deterministic and matches the engine's totals.
    let (naive_rows2, naive_total2, _) = run_naive_legacy_linear(&events, dt, max_steps);
    assert_eq!(naive_rows2, naive_rows);
    assert_eq!(naive_total2, naive_total);
}

#[test]
fn ring_pruning_preserves_pending_cap_and_residual_invariants() {
    let dt = 1000.0 / 120.0;

    // Case A: Legacy q=12 rolling under a 2000 px/s cap with linear
    // acceleration (144 units per event). The natural per-step delta is far
    // above the cap, so the batch spends a long tail draining under the cap
    // after every segment has finished -- exactly the state where finished
    // segments must still keep the ring open (`segments` non-empty) for the
    // geometric cap drain and `has_pending()`.
    let mut s = default_settings();
    s.max_speed_px_s = Some(2000.0);
    s.acceleration_max = 1.0;
    s.motion_options.precision = Precision::Legacy;
    let eff = effective(&s);
    assert_eq!(eff.quantum, 12);
    assert!(!eff.instant);
    let n = 40usize;
    let events: Vec<(f64, f64)> = (0..n).map(|i| (i as f64 * 50.0, -120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut max_len = 0usize;
    let mut prev_pending: Option<i64> = None;
    let mut drain_steps = 0usize;
    let mut drain_residual: Option<f64> = None;
    let mut drain_final_target: Option<i64> = None;
    let mut drained = false;
    let per_frame_cap = 2000.0 * dt / 1000.0;
    for _ in 0..900 {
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
        let after_last_event = ei == events.len();
        let before_emitted = engine.axes[0].emitted;
        for out in engine.step(dt, now) {
            assert!(out.delta <= 0, "capped legacy emitted {out:?} at {now}");
            assert!(out.delta.abs() <= MAX_STEP_OUTPUT);
            total += out.delta as i64;
        }
        let st = &engine.axes[0];
        max_len = max_len.max(st.segments.len());
        assert_eq!(st.emitted, total, "emitted/total drift at {now}");
        assert!(st.phys.is_none());
        // Segments stay bounded while the ring is open.
        if !st.segments.is_empty() {
            assert!(
                st.segments.len() <= 8,
                "capped ring segments len {} at {now}",
                st.segments.len()
            );
            assert_eq!(st.batch_sign, -1.0);
            assert_eq!(st.quantum, 12);
        }
        // Pending is exactly "ring open or cap tail not yet emitted": a
        // finished batch may only keep segments while it is draining.
        assert_eq!(
            engine.has_pending(),
            !st.segments.is_empty() || st.phys.is_some() || st.emitted != st.final_target,
            "has_pending mismatch at {now}"
        );
        if st.emitted != st.final_target {
            assert!(
                engine.has_pending(),
                "unfinished batch reported idle at {now}"
            );
            assert!(
                !st.segments.is_empty(),
                "ring emptied while cap tail still pending at {now}"
            );
            assert!(
                st.emitted >= st.final_target,
                "emitted overshot final target at {now}: {} < {}",
                st.emitted,
                st.final_target
            );
        } else {
            // Idle/invariant: an empty ring has fully reset batch bookkeeping.
            assert!(st.segments.is_empty());
            assert_eq!(st.base, st.emitted);
            assert_eq!(st.batch_sign, 0.0);
            assert_eq!(st.quantum, 1);
            assert_eq!(st.batch_magnitude, 0.0);
            assert_eq!(st.legacy_residual, 0.0);
            assert_eq!(st.cap_carry, 0.0);
        }
        // Quantizer residual stays inside one quantum while cap output is
        // emitted in whole units (no ±480 clamp debt in this configuration).
        assert!(
            st.legacy_residual.abs() < 12.0 + 1e-9,
            "legacy residual {} out of quantum at {now}",
            st.legacy_residual
        );
        // Rate-budget carry stays within one frame of budget plus the 1.0
        // "unused" sentinel, never negative beyond the floor epsilon.
        assert!(
            (-1e-6..=1.0 + per_frame_cap + 1e-6).contains(&st.cap_carry),
            "cap carry {} out of bounds at {now}",
            st.cap_carry
        );
        // After the last event, pending must shrink strictly every frame
        // (q=12 spends the budget in single units; limit >= 16 per frame).
        if after_last_event && st.emitted != st.final_target {
            let pending = (st.final_target - st.emitted).abs();
            if let Some(prev) = prev_pending {
                assert!(
                    pending < prev,
                    "pending did not shrink at {now}: {prev} -> {pending}"
                );
            }
            assert!(st.emitted < before_emitted, "no cap progress at {now}");
        }
        // Cap-drain tail: once every segment is finished the ring still holds
        // a compact done-accumulator while `emitted != final_target`; the
        // target and residual stay fixed and the list is tiny.
        if !st.segments.is_empty()
            && st.segments.iter().all(|seg| seg.progress() >= 1.0)
            && st.emitted != st.final_target
        {
            drain_steps += 1;
            assert!(
                st.segments.len() <= 2,
                "cap-drain ring len {} at {now}",
                st.segments.len()
            );
            match drain_residual {
                Some(res) => assert_eq!(
                    st.legacy_residual, res,
                    "residual changed during finished cap drain at {now}"
                ),
                None => drain_residual = Some(st.legacy_residual),
            }
            match drain_final_target {
                Some(ft) => assert_eq!(ft, st.final_target, "final target moved during drain"),
                None => drain_final_target = Some(st.final_target),
            }
        } else if st.emitted == st.final_target {
            drain_residual = None;
            drain_final_target = None;
        }
        if after_last_event {
            prev_pending = Some((st.final_target - st.emitted).abs());
            if !engine.has_pending() {
                drained = true;
                break;
            }
        }
    }
    assert!(drained, "capped legacy burst did not drain");
    assert!(
        drain_steps > 10,
        "test must exercise a multi-frame finished cap-drain tail, got {drain_steps}"
    );
    assert!(
        max_len >= 3,
        "expected overlapping segments, max len {max_len}"
    );
    assert_eq!(total, -5760, "40 x 144 units under a cap");
    let st = &engine.axes[0];
    assert!(st.segments.is_empty());
    assert!(st.phys.is_none());
    assert_eq!(st.emitted, st.final_target);
    assert_eq!(st.base, st.emitted);
    assert_eq!(st.batch_magnitude, 0.0);
    assert_eq!(st.legacy_residual, 0.0);
    assert_eq!(st.cap_carry, 0.0);
    assert!(!engine.has_pending());
    // Further steps stay silent and idle.
    for _ in 0..3 {
        now += dt;
        assert!(engine.step(dt, now).is_empty());
    }
    // Case B: whole-notch compatibility output (q=120) under the 600 px/s
    // floor cap. The rate budget banks whole 120-unit notches across frames
    // while the ring is open and during the finished drain: carry must stay
    // non-negative and bounded by one quantum plus a frame of budget, every
    // row must be a whole notch within ±480, and the total must be preserved.
    let mut s = default_settings();
    s.max_speed_px_s = Some(600.0);
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let eff = effective(&s);
    assert_eq!(eff.quantum, 120);
    let n = 16usize;
    let events: Vec<(f64, f64)> = (0..n).map(|i| (i as f64 * 50.0, -120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut max_len = 0usize;
    let mut drain_steps = 0usize;
    let mut prev_pending: Option<i64> = None;
    let mut drained = false;
    let per_frame_cap = 600.0 * dt / 1000.0;
    for _ in 0..900 {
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
        let after_last_event = ei == events.len();
        for out in engine.step(dt, now) {
            assert!(
                out.delta < 0 && out.delta % 120 == 0,
                "whole-notch cap emitted {out:?} at {now}"
            );
            assert!(out.delta.abs() <= MAX_STEP_OUTPUT);
            total += out.delta as i64;
        }
        let st = &engine.axes[0];
        max_len = max_len.max(st.segments.len());
        assert_eq!(st.emitted, total, "emitted/total drift at {now}");
        assert!(st.phys.is_none());
        if !st.segments.is_empty() {
            assert!(
                st.segments.len() <= 8,
                "whole-notch ring segments len {} at {now}",
                st.segments.len()
            );
            assert_eq!(st.quantum, 120);
            assert_eq!(st.batch_sign, -1.0);
        }
        assert_eq!(
            engine.has_pending(),
            !st.segments.is_empty() || st.phys.is_some() || st.emitted != st.final_target,
            "has_pending mismatch at {now}"
        );
        if st.emitted != st.final_target {
            assert!(st.emitted >= st.final_target);
            assert!(!st.segments.is_empty());
        } else {
            assert!(st.segments.is_empty());
            assert_eq!(st.base, st.emitted);
            assert_eq!(st.batch_sign, 0.0);
            assert_eq!(st.quantum, 1);
            assert_eq!(st.batch_magnitude, 0.0);
            assert_eq!(st.legacy_residual, 0.0);
            assert_eq!(st.cap_carry, 0.0);
        }
        // Residual stays inside one 120-unit quantum: whole-notch output is
        // emitted on the quantum grid (no ±480 clamp debt here either).
        assert!(
            st.legacy_residual.abs() < 120.0 + 1e-9,
            "whole-notch residual {} out of quantum at {now}",
            st.legacy_residual
        );
        // Budget banking: unspent budget only accumulates while saving for a
        // whole notch (bounded by one quantum + one frame of cap).
        assert!(
            (-1e-6..=120.0 + per_frame_cap + 1e-6).contains(&st.cap_carry),
            "whole-notch carry {} out of bounds at {now}",
            st.cap_carry
        );
        // Finished drain: tiny ring, whole-notch output only (possibly a 0
        // banking frame), pending never grows and shrinks whenever a notch is
        // emitted (so it reaches 0 within the frame budget).
        if !st.segments.is_empty()
            && st.segments.iter().all(|seg| seg.progress() >= 1.0)
            && st.emitted != st.final_target
        {
            drain_steps += 1;
            assert!(
                st.segments.len() <= 2,
                "drain ring len {} at {now}",
                st.segments.len()
            );
        }
        if after_last_event {
            let pending = (st.final_target - st.emitted).abs();
            if let Some(prev) = prev_pending {
                assert!(
                    pending <= prev,
                    "pending grew at {now}: {prev} -> {pending}"
                );
            }
            prev_pending = Some(pending);
            if !engine.has_pending() {
                drained = true;
                break;
            }
        }
    }
    assert!(drained, "whole-notch capped burst did not drain");
    assert!(
        drain_steps > 10,
        "whole-notch test must exercise the finished cap-drain tail, got {drain_steps}"
    );
    // Whole-notch events have `distance == 120 == quantum`, so every segment
    // is a `short_legacy` one that finishes on its first step; overlapped
    // compaction never needs more than the done-accumulator plus one new
    // segment. The multi-frame drain tail is still a finished ring.
    assert!(
        max_len <= 2,
        "whole-notch short segments should compact to <= 2, max len {max_len}"
    );
    assert_eq!(total, -1920, "16 whole notches preserved under the cap");
    let st = &engine.axes[0];
    assert!(st.segments.is_empty());
    assert!(st.phys.is_none());
    assert_eq!(st.emitted, st.final_target);
    assert_eq!(st.base, st.emitted);
    assert_eq!(st.batch_magnitude, 0.0);
    assert_eq!(st.legacy_residual, 0.0);
    assert_eq!(st.cap_carry, 0.0);
    assert!(!engine.has_pending());
}

// -----------------------------------------------------------------------
// Regression tests for the core-audit E-5 / S-2 / R-5 follow-ups.
// -----------------------------------------------------------------------

#[test]
fn extreme_finite_delta_is_bounded_and_clears_pending() {
    // E-5: `on_wheel` accepts arbitrary finite f64 deltas from the public API.
    // Huge inputs used to saturate `final_magnitude` to i64::MAX and overflow
    // `base + sign * magnitude` in debug builds / queue effectively-unbounded
    // travel. Deltas are clamped to the platform i32 envelope and the queued
    // target is bounded by the per-axis pending limit for every engine mode.
    let dt = 1000.0 / 120.0;
    let mut whole = default_settings();
    whole.motion_options.precision = Precision::Unit;
    whole.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut legacy_fine = default_settings();
    legacy_fine.motion_options.precision = Precision::Unit;
    let mut pulse = default_settings();
    pulse.motion_options.precision = Precision::Unit;
    pulse.easing_mode = EasingMode::Pulse;
    let mut adaptive = default_settings();
    adaptive.motion_options.precision = Precision::Unit;
    adaptive.motion_options.adaptive = true;
    adaptive.easing_mode = EasingMode::Pulse;

    let cases: Vec<(&str, AppSettings, i64)> = vec![
        ("physics", AppSettings::default(), 14_400),
        ("adaptive", adaptive, 14_400),
        ("legacy-12", default_settings(), 115_200),
        ("legacy-fine", legacy_fine, 115_200),
        ("pulse", pulse, 115_200),
        ("whole-notch", whole, 115_200),
    ];
    for (label, s, limit) in cases {
        let eff = effective(&s);
        for delta in [f64::MAX, -f64::MAX, 1e300, -1e300, 1e12, -1e12] {
            let (rows, total, pending) = run_eff(&eff, &[(0.0, delta)], dt, 600);
            assert!(
                !pending,
                "{label} delta={delta}: pending must clear; total={total} rows={rows:?}"
            );
            assert!(
                rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
                "{label} delta={delta}: step over ±{MAX_STEP_OUTPUT}: {rows:?}"
            );
            assert_eq!(
                rows.iter().map(|r| r.1).sum::<i32>(),
                total,
                "{label} delta={delta}: row sum"
            );
            assert!(
                i64::from(total.unsigned_abs()) <= limit + 240,
                "{label} delta={delta}: total {total} exceeds bounded pending limit {limit}"
            );
        }
    }
    // The clamp is the platform envelope: i32-bounded deltas are untouched.
    assert_eq!(MAX_WHEEL_DELTA, i32::MAX as f64);
}

#[test]
fn extreme_delta_follow_up_with_nonzero_base_does_not_overflow_or_retract() {
    // E-5: a second extreme event after the axis has already emitted travel
    // (`base != 0`) must neither overflow the signed target arithmetic nor
    // retract/misbehave. Same-direction follow-ups stay monotonic and bounded;
    // opposite-direction huge events cancel/reverse cleanly.
    let dt = 1000.0 / 120.0;
    let eff = effective(&AppSettings::default()); // Physics Fine

    // Same direction: 120 then f64::MAX at 50 ms.
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0), (50.0, f64::MAX)], dt, 800);
    assert!(!pending, "same-direction pending must clear; rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 >= 0), "backward step: {rows:?}");
    assert!(
        rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
        "step over ±{MAX_STEP_OUTPUT}: {rows:?}"
    );
    assert!(
        i64::from(total) <= 14_400 + 480,
        "total {total} not bounded by the pending limit"
    );

    // Opposite direction: 120 emitted, then -f64::MAX; reversal resets the
    // batch and starts a bounded negative target from the emitted base.
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0), (50.0, -f64::MAX)], dt, 800);
    assert!(!pending, "reversal pending must clear; rows={rows:?}");
    assert!(
        rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
        "step over ±{MAX_STEP_OUTPUT}: {rows:?}"
    );
    assert!(
        i64::from(total.unsigned_abs()) <= 14_400 + 480,
        "total {total} not bounded by the pending limit"
    );
}

#[test]
fn extreme_highres_delta_with_subnormal_gap_stays_bounded() {
    // E-5: two HighRes events with a clamped huge delta and a subnormal
    // positive gap make the high-res velocity rate overflow to +∞. The
    // soft-knee factor then became NaN (inf/inf), which used to bypass the
    // ordered pending-limit check. Non-finite velocity estimates are treated
    // as zero, and the pending bound still applies.
    let dt = 1000.0 / 120.0;
    let mut s = AppSettings::default();
    s.high_res_soft_knee_boost = 4.0;
    let eff = effective(&s);
    let events = [(0.0, f64::MAX), (1e-300, f64::MAX)];
    let sources = [InputSource::HighResWheel, InputSource::HighResWheel];
    let (rows, total, pending) = run_mixed_events(&[&eff, &eff], &sources, &events, dt, 800);
    assert!(!pending, "pending must clear; rows={rows:?}");
    assert!(
        rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT),
        "step over ±{MAX_STEP_OUTPUT}: {rows:?}"
    );
    assert!(
        i64::from(total.unsigned_abs()) <= 14_400 + 480,
        "total {total} not bounded"
    );
}

#[test]
fn non_finite_api_timestamps_are_ignored() {
    // E-5: a NaN/∞ timestamp used to poison `accel.last_event_ms` for the rest
    // of the session (every later gap non-finite, disabling acceleration and
    // estimators). Invalid timestamps are ignored outright.
    let eff = effective(&AppSettings::default());
    let mut engine = ScrollEngine::new();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        engine.on_wheel(Axis::Vertical, 120.0, bad, &eff, InputSource::Wheel);
        assert!(!engine.has_pending(), "at_ms={bad} must not enqueue motion");
        assert!(engine.step(8.333, 8.333).is_empty());
    }
    // The axis still works normally afterwards and acceleration estimators
    // were not poisoned by the ignored events.
    engine.on_wheel(Axis::Vertical, 120.0, 0.0, &eff, InputSource::Wheel);
    let mut total = 0;
    let mut now = 0.0;
    for _ in 0..400 {
        now += 1000.0 / 120.0;
        for o in engine.step(1000.0 / 120.0, now) {
            assert!(o.delta.abs() <= MAX_STEP_OUTPUT);
            total += o.delta;
        }
        if !engine.has_pending() {
            break;
        }
    }
    assert!(!engine.has_pending());
    assert!(total > 0);
}

#[test]
fn zero_or_negative_speed_cap_is_unlimited_in_engine_and_sanitize() {
    // S-2: the engine treats zero, negative and non-finite `max_speed_px_s` as
    // unlimited, and `sanitize` now normalises those to `None` instead of
    // turning them into a 600 px/s cap.
    let s = AppSettings::default();
    let dt = 1000.0 / 120.0;
    let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
    let (uncapped_rows, _) = run(&s, &events, dt, 800);
    for cap in [
        Some(0.0),
        Some(-0.0),
        Some(-100.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
    ] {
        let mut e = effective(&s);
        e.max_speed_px_s = cap;
        let (rows, _, _) = run_events(&e, &events, dt, 800);
        assert_eq!(rows, uncapped_rows, "cap {cap:?} must behave as unlimited");
    }
    assert_eq!(effective_speed_cap(Some(300.0)), Some(MIN_SPEED_CAP_PX_S));
    assert_eq!(effective_speed_cap(Some(0.0)), None);
    assert_eq!(effective_speed_cap(Some(-1.0)), None);
    assert_eq!(effective_speed_cap(Some(f64::NAN)), None);
    assert_eq!(effective_speed_cap(Some(1200.0)), Some(1200.0));

    // `Some(0)` is the old config spelling for "unlimited"; after sanitize the
    // stored value and the engine agree.
    let mut stored = AppSettings::default();
    stored.max_speed_px_s = Some(0.0);
    stored.sanitize();
    assert_eq!(stored.max_speed_px_s, None);
    let (rows, _, _) = run_events(&effective(&stored), &events, dt, 800);
    assert_eq!(rows, uncapped_rows);
}

#[test]
fn whole_notch_zoom_quantises_sensitivity_to_whole_notches() {
    // R-5: Ctrl+zoom in a discrete-wheel app (PreserveWholeNotches) is still
    // zoom, but the engine may only emit whole 120-unit steps, so the
    // zoom-sensitivity-scaled target rounds to whole notches. step 144 × zoom 2
    // = 288 -> 240; step 120 × zoom 2 = 240 stays 240.
    let mut s = default_settings();
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut eff = effective(&s);
    eff.speed_scale = 2.0;
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0)], 1000.0 / 120.0, 200);
    assert!(!pending);
    assert!(rows.iter().all(|r| r.1 % 120 == 0), "rows={rows:?}");
    assert_eq!(total, 240, "288 rounds to 240 (two whole notches)");

    let mut s = default_settings();
    s.step_size_px = 120.0;
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut eff = effective(&s);
    eff.speed_scale = 2.0;
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0)], 1000.0 / 120.0, 200);
    assert!(!pending);
    assert!(rows.iter().all(|r| r.1 % 120 == 0), "rows={rows:?}");
    assert_eq!(total, 240);
}
