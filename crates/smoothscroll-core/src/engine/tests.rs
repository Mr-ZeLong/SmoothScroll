// Unit tests for the motion engine. Golden-vector integration tests live in
// `tests/oracle_vectors.rs` and `tests/oracle_highres_vectors.rs`.

use super::*;
use crate::routing::EffectiveConfig;
use crate::settings::{
    AppSettings, DeviceProfile, MotionOptions, Precision, ScrollProfile, WheelOutputMode,
    MAX_ANIMATION_TIME_MS, MIN_ANIMATION_TIME_MS,
};

fn effective(settings: &AppSettings) -> EffectiveConfig {
    // The single resolved representation: mode/V3/whole-notch/quantum are
    // derived once from settings (`from_settings`) instead of re-derived
    // by each test.
    EffectiveConfig::from_settings(settings)
}

/// Resolve an event exactly like `routing::resolve_route` does for a
/// reduce-motion / animation-disabled input (`instant = true`). This keeps the
/// event's resolved quantum: default Physics settings fall back to Legacy with
/// q=12 (`mode.rs` `legacy_fallback`), whole-notch resolves to q=120, and
/// Pulse/Legacy Fine resolve to q=1.
fn instant_effective(settings: &AppSettings) -> EffectiveConfig {
    let mut eff = EffectiveConfig::base_from_settings(settings);
    eff.resolve(settings, true);
    eff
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
    s.motion_options.flick_momentum = false;
    s
}

/// The stock style-v4 Physics feel (144/260/20/4) used by the oracle-pinned
/// engine tests; the live default moved to the style-v5 Apple-style glide.
fn stock_v4_physics_settings() -> AppSettings {
    let mut s = AppSettings::default();
    s.step_size_px = 144.0;
    s.animation_time_ms = 260.0;
    s.max_velocity = 20.0;
    s.acceleration_max = 4.0;
    s.tail_to_head_ratio = 5.0;
    s.easing_mode = EasingMode::QuinticOut;
    s.motion_options.precision = Precision::Unit;
    s.motion_options.physics = true;
    s.motion_options.adaptive = false;
    s.motion_options.flick_momentum = false;
    s
}

#[test]
fn apple_style_default_is_a_long_inertial_physics_glide() {
    let s = AppSettings::default();
    assert_eq!(s.style_default_version, 6);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (120.0, 400.0, 20.0, 2.5)
    );
    assert!(s.motion_options.flick_momentum);
    let dt = 1000.0 / 160.0;
    let (rows, total, pending) = run_events(&effective(&s), &[(0.0, -120.0)], dt, 400);
    assert!(!pending);
    assert_eq!(total, -120);
    assert_eq!(
        rows.len(),
        53,
        "one notch glides across ~53 frames at 160 Hz"
    );
    assert!(rows.iter().all(|r| r.1.abs() <= 4), "max step ≤ 4 px");
    assert_eq!(rows[0].1, -4, "immediate onset");
    let settle = rows.last().map(|r| r.0).unwrap_or(0.0);
    assert!((360.0..=400.0).contains(&settle), "settle={settle}");
    // Fast 12-notch burst: ~2x Mac Mouse Fix-style acceleration, no fly-away.
    let events: Vec<(f64, f64)> = (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect();
    let (rows, total, pending) = run_events(&effective(&s), &events, dt, 2000);
    assert!(!pending);
    assert_eq!(total, -3015);
    assert!(rows.iter().all(|r| r.1.abs() <= 39));
    // Quick 4-notch flick picks up a momentum tail.
    let flick: Vec<(f64, f64)> = (0..4).map(|i| (i as f64 * 20.0, -120.0)).collect();
    let (rows, total, pending) = run_events(&effective(&s), &flick, dt, 2000);
    assert!(!pending);
    assert_eq!(total, -651);
    let settle = rows.last().map(|r| r.0).unwrap_or(0.0);
    assert!(settle > 560.0, "flick momentum tail settle={settle}");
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
        let mut s = stock_v4_physics_settings();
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
    let s = stock_v4_physics_settings(); // Physics 144/260/20/4, Fine (q=1)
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
    let physics = effective(&stock_v4_physics_settings());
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
    let mut instant = effective(&stock_v4_physics_settings());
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
    let mut s = stock_v4_physics_settings(); // Physics + Fine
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
    let s = stock_v4_physics_settings(); // Physics 144/260/20/4, Fine, v3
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
    let s = stock_v4_physics_settings(); // Physics 144/260/20/4, Fine, v3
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
    let mut s = stock_v4_physics_settings();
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
    let mut s = stock_v4_physics_settings();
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
    let s = stock_v4_physics_settings(); // Physics 144/260/20/4, Fine (q=1)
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
    let mut legacy = stock_v4_physics_settings();
    legacy.motion_options.precision = Precision::Unit;
    legacy.motion_options.physics = false;
    legacy.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut physics = stock_v4_physics_settings();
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
    let mut legacy = stock_v4_physics_settings();
    legacy.motion_options.precision = Precision::Unit;
    legacy.motion_options.physics = false;
    let mut physics_cfg = stock_v4_physics_settings();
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
    let s = stock_v4_physics_settings();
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
    let mut legacy = stock_v4_physics_settings();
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
                let mut s = stock_v4_physics_settings();
                s.motion_options.precision = Precision::Twelve;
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
    let s = stock_v4_physics_settings();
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
        let mut s = stock_v4_physics_settings();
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
        // A sub-quantum event is dropped and an opposite-direction event can
        // cancel an equally small backlog, so a non-empty event list may
        // legitimately drain to zero; only the bound is an invariant here.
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
        // After the last event, pending never grows; once every segment has
        // finished the cap tail must shrink strictly every frame. While an
        // eased segment is still running the natural per-step demand can be
        // below one quantum (an idle frame is valid easing, not a stall).
        if after_last_event && st.emitted != st.final_target {
            let pending = (st.final_target - st.emitted).abs();
            if let Some(prev) = prev_pending {
                assert!(
                    pending <= prev,
                    "pending grew at {now}: {prev} -> {pending}"
                );
            }
            let all_segments_finished = st.segments.iter().all(|seg| seg.progress() >= 1.0);
            if all_segments_finished {
                if let Some(prev) = prev_pending {
                    assert!(
                        pending < prev,
                        "finished cap drain did not shrink at {now}: {prev} -> {pending}"
                    );
                }
                assert!(st.emitted < before_emitted, "no cap progress at {now}");
            }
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
        ("physics", stock_v4_physics_settings(), 14_400),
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
    let eff = effective(&stock_v4_physics_settings()); // Physics Fine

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
    let mut s = stock_v4_physics_settings();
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
    let eff = effective(&stock_v4_physics_settings());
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
    let s = stock_v4_physics_settings();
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
    let mut stored = stock_v4_physics_settings();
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

// -----------------------------------------------------------------------
// Audit 2026-12-31 core fixes: P1-2 (instant quantum mismatch), P1-3
// (reversal / coast brake while a finished batch still owes travel) and
// P2-6 (capped backlog drain-time bound).
// -----------------------------------------------------------------------

/// Events after `rev_at` may only be pushed in `rev_dir` (0 or negative rows);
/// an opposite-direction reversal must not emit the old direction again.
fn assert_no_old_direction_after(rows: &[(f64, i32)], rev_at: f64, old_sign: i32, label: &str) {
    let mut after: i64 = 0;
    for (t, d) in rows {
        if *t > rev_at + 1e-9 {
            assert!(
                *d as i64 * old_sign as i64 <= 0,
                "{label}: old-direction output {d} at {t:.2} ms after reversal at {rev_at:.1} ms; rows={rows:?}"
            );
            after += *d as i64;
        }
    }
    assert!(
        after.abs() > 0 || rows.iter().all(|(t, _)| *t <= rev_at + 1e-9),
        "{label}: reversal produced no new-direction output; rows={rows:?}"
    );
}

#[test]
fn instant_same_tick_events_coalesce_without_dropping_travel() {
    // P1-2: reduce-motion / animation-disabled batches force the segment
    // output quantum to 1 while the routed event's effective quantum is 12
    // (default Physics -> Legacy fallback) or 120 (whole-notch). The old
    // "settle a draining batch with a different quantum" branch compared the
    // forced 1 against the event's 12/120 and cleared the pending batch on
    // every follow-up event, so only the last event of each tick survived.
    let dt = 1000.0 / 120.0;

    // Stock v4 default settings, reduce motion: Legacy q=12, instant.
    let s = stock_v4_physics_settings();
    let inst = instant_effective(&s);
    assert_eq!(inst.engine_mode, EngineMode::Legacy);
    assert_eq!(inst.quantum, 12);
    assert!(inst.instant);

    // Two same-tick notches (0 and 4 ms): 144 + 144 = 288 (no acceleration
    // for the second event of a burst).
    let (rows, total, pending) = run_eff(&inst, &[(0.0, 120.0), (4.0, 120.0)], dt, 100);
    assert!(!pending, "same-tick instant pending: rows={rows:?}");
    assert_eq!(total, 288, "both same-tick notches must be emitted");
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![288],
        "instant output is one frame"
    );

    // Three same-tick notches (0, 4, 7 ms): the third event is a rolling
    // burst event (burst_events == 3, gap 3 ms -> full acceleration at am=4),
    // so distance = 144 * (1 + 3) = 576; total = 144 + 144 + 576 = 864.
    let (rows, total, pending) =
        run_eff(&inst, &[(0.0, 120.0), (4.0, 120.0), (7.0, 120.0)], dt, 100);
    assert!(!pending, "three same-tick instant pending: rows={rows:?}");
    assert_eq!(total, 864, "all three same-tick notches must be preserved");
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![480, 384],
        "864 needs two clamped frames"
    );

    // Whole-notch instant resolves to q=120 but still emits raw instant
    // segments (quantum forced to 1): two same-tick notches -> 2 * 144.
    let mut whole = stock_v4_physics_settings();
    whole.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let whole_inst = instant_effective(&whole);
    assert_eq!(whole_inst.engine_mode, EngineMode::WholeNotch);
    assert_eq!(whole_inst.quantum, 120);
    assert!(whole_inst.instant);
    let (rows, total, pending) = run_eff(&whole_inst, &[(0.0, 120.0), (4.0, 120.0)], dt, 100);
    assert!(!pending, "whole-notch instant pending: rows={rows:?}");
    assert_eq!(total, 288, "whole-notch instant keeps both events");
    assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![288]);

    // A single instant event is unchanged: full travel in one frame.
    let (rows, total, pending) = run_eff(&inst, &[(0.0, -120.0)], dt, 100);
    assert!(!pending);
    assert_eq!(total, -144);
    assert_eq!(rows.len(), 1);
}

#[test]
fn instant_pending_beyond_step_clamp_is_preserved_across_ticks() {
    // P1-2: an instant batch whose target exceeds the ±480 per-step clamp
    // keeps `emitted != final_target` across ticks. A follow-up event arriving
    // while that remainder is still pending must extend the batch (coalesce),
    // not clear it.
    let dt = 1000.0 / 120.0;
    let s = stock_v4_physics_settings();
    let inst = instant_effective(&s); // Legacy q=12, instant

    // +1200 -> 1440 px target: frame 1 emits 480, frame 2 emits 480 (960
    // emitted, 480 pending). +120 at 20 ms (processed on frame 3) must be
    // added: 1440 + 144 = 1584.
    let (rows, total, pending) = run_eff(&inst, &[(0.0, 1200.0), (20.0, 120.0)], dt, 200);
    assert!(!pending, "pending>480 follow-up: rows={rows:?}");
    assert_eq!(total, 1584, "the pending 480 must not be dropped");
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![480, 480, 480, 144],
        "remainder plus follow-up drains at ≤480/frame"
    );

    // Whole-notch instant (effective q=120, forced output q=1): same test.
    let mut whole = stock_v4_physics_settings();
    whole.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let whole_inst = instant_effective(&whole);
    let (rows, total, pending) = run_eff(&whole_inst, &[(0.0, 1200.0), (20.0, 120.0)], dt, 200);
    assert!(!pending, "whole-notch pending>480: rows={rows:?}");
    assert_eq!(total, 1584);
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![480, 480, 480, 144]
    );
}

#[test]
fn instant_and_non_instant_mixed_events_preserve_travel() {
    // P1-2: an instant batch followed/preceded by a non-instant event with
    // the same resolved quantum (12) must preserve pending travel in both
    // directions and on a same-tick reversal.
    let dt = 1000.0 / 120.0;
    let instant = instant_effective(&stock_v4_physics_settings()); // q=12 instant
    let legacy = effective(&default_settings()); // q=12 non-instant, am=10
    assert_eq!(legacy.quantum, 12);
    assert!(!legacy.instant);

    // instant -> non-instant, same direction: 1440 target, 480+480 emitted by
    // the time the second event arrives; the instant batch's remaining 480 is
    // carried and the 144 follow-up joins it: 1440 + 144 = 1584.
    let (rows, total, pending) = run_mixed_events(
        &[&instant, &legacy],
        &[],
        &[(0.0, 1200.0), (20.0, 120.0)],
        dt,
        200,
    );
    assert!(!pending, "instant->non-instant pending: rows={rows:?}");
    assert_eq!(total, 1584, "instant remainder + follow-up preserved");
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![480, 480, 480, 144]
    );

    // non-instant -> instant, same direction: legacy 3600 -> 4320 px target;
    // the instant follow-up (+144) arrives while the legacy segment is still
    // active, so the whole target jumps to 4464 and drains at 480/frame.
    let (rows, total, pending) = run_mixed_events(
        &[&legacy, &instant],
        &[],
        &[(0.0, 3600.0), (20.0, 120.0)],
        dt,
        400,
    );
    assert!(!pending, "non-instant->instant pending: rows={rows:?}");
    assert_eq!(total, 4464, "legacy target + instant follow-up preserved");
    assert!(rows.iter().all(|r| r.1 >= 0), "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1.abs() <= MAX_STEP_OUTPUT));

    // instant -> non-instant, opposite direction: 960 already emitted, the
    // remaining 480 is cancelled and a fresh -144 batch starts.
    let (rows, total, pending) = run_mixed_events(
        &[&instant, &legacy],
        &[],
        &[(0.0, 1200.0), (20.0, -120.0)],
        dt,
        400,
    );
    assert!(!pending, "instant->non-instant reversal: rows={rows:?}");
    assert_eq!(total, 960 - 144, "pending 480 cancelled, then -144");
    assert_no_old_direction_after(&rows, 20.0, 1, "instant->non-instant reversal");
}

#[test]
fn reversal_during_ring_cap_drain_cancels_backlog() {
    // P1-3: a ring batch whose segments have all finished can still be
    // draining under `max_speed_px_s`. An opposite-direction event during that
    // drain used to be invisible to `has_active`: it was appended to the old
    // batch and emitted in the OLD direction. It must cancel the remainder and
    // emit the new direction.
    let dt = 1000.0 / 120.0;
    let mut core_events: Vec<(f64, f64)> = (0..10).map(|i| (i as f64 * 50.0, 120.0)).collect();
    core_events.extend([(1000.0, -120.0), (1100.0, -120.0), (1200.0, -120.0)]);
    // am=1 neutralises the legacy velocity term so every notch is 144 px.
    // The cap limits the natural eased demand (5 px/frame) instead of
    // emitting the whole remaining target at cap rate from the first frame:
    // 543 px (Pulse) / 513 px (Legacy) are emitted by 1000 ms (the reversal
    // tick). Cancel the remainder and emit -144x3 = -432: totals 111 / 81.

    // Pulse Fine (V3 ring, q=1), T=260, cap 600.
    let mut pulse = stock_v4_physics_settings();
    pulse.animation_time_ms = 260.0;
    pulse.acceleration_max = 1.0;
    pulse.max_speed_px_s = Some(600.0);
    pulse.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    pulse.easing_mode = EasingMode::Pulse;
    let pulse_eff = effective(&pulse);
    assert_eq!(pulse_eff.engine_mode, EngineMode::Pulse);
    assert_eq!(pulse_eff.quantum, 1);
    let (rows, total, pending) = run_eff(&pulse_eff, &core_events, dt, 4000);
    assert!(!pending, "pulse cap-drain reversal pending: rows={rows:?}");
    assert_eq!(total, 111, "pulse cap-drain reversal total");
    let before: i64 = rows
        .iter()
        .filter(|r| r.0 < 1000.0 - 1e-9)
        .map(|r| r.1 as i64)
        .sum();
    assert_eq!(before, 543, "emitted before reversal");
    assert_no_old_direction_after(&rows, 1000.0, 1, "pulse cap drain");

    // Legacy q=12, T=220, cap 600: each notch 144; natural easing emits 513
    // before the reversal tick (1440 target, remainder cancelled).
    let mut legacy = stock_v4_physics_settings();
    legacy.animation_time_ms = 220.0;
    legacy.acceleration_max = 1.0;
    legacy.max_speed_px_s = Some(600.0);
    legacy.motion_options = MotionOptions {
        precision: Precision::Legacy,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    let legacy_eff = effective(&legacy);
    assert_eq!(legacy_eff.engine_mode, EngineMode::Legacy);
    assert_eq!(legacy_eff.quantum, 12);
    let (rows, total, pending) = run_eff(&legacy_eff, &core_events, dt, 4000);
    assert!(!pending, "legacy cap-drain reversal pending: rows={rows:?}");
    assert_eq!(total, 81, "legacy cap-drain reversal total");
    assert_no_old_direction_after(&rows, 1000.0, 1, "legacy cap drain");

    // Whole-notch q=120, cap 600, T=220: 720 delta -> 864 -> rounds to 840
    // (7 notches). At 400 ms only 120 has been emitted, so 720 is pending; the
    // reverse -120 (rounds to 120) must cancel it: 120 - 120 = 0.
    let mut whole = stock_v4_physics_settings();
    whole.acceleration_max = 1.0;
    whole.max_speed_px_s = Some(600.0);
    whole.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let whole_eff = effective(&whole);
    assert_eq!(whole_eff.engine_mode, EngineMode::WholeNotch);
    assert_eq!(whole_eff.quantum, 120);
    let (rows, total, pending) = run_eff(&whole_eff, &[(0.0, 720.0), (400.0, -120.0)], dt, 2000);
    assert!(
        !pending,
        "whole-notch cap-drain reversal pending: rows={rows:?}"
    );
    assert_eq!(total, 0, "whole-notch cap-drain reversal total");
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![120, -120],
        "one emitted notch, then the reverse notch"
    );
    assert_no_old_direction_after(&rows, 400.0, 1, "whole-notch cap drain");
    assert!(
        rows.iter().all(|r| r.1 % 120 == 0),
        "whole-notch rows stay whole notches: {rows:?}"
    );
}

#[test]
fn reversal_during_no_cap_tail_cancels_remainder() {
    // P1-3 without a speed cap: a short animation duration can leave travel
    // beyond what the ±480/frame clamp could emit while the segment elapsed,
    // so the batch is finished yet still draining. Legacy Fine T=50,
    // am=1: 3600 delta -> 4320 px; 7 frames x 480 = 3360 emitted by 58.33 ms,
    // 960 pending when the reverse -120 arrives at 60 ms. Cancel 960 and emit
    // -144: total 3360 - 144 = 3216.
    let dt = 1000.0 / 120.0;
    let mut s = default_settings();
    s.motion_options.precision = Precision::Unit;
    s.animation_time_ms = 50.0;
    s.acceleration_max = 1.0;
    let eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::Legacy);
    assert_eq!(eff.quantum, 1);
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 3600.0), (60.0, -120.0)], dt, 800);
    assert!(!pending, "no-cap tail reversal pending: rows={rows:?}");
    assert_eq!(total, 3360 - 144, "pending tail cancelled, reverse emitted");
    assert_no_old_direction_after(&rows, 60.0, 1, "no-cap T=50 tail");
    let before: i64 = rows.iter().filter(|r| r.0 < 60.0).map(|r| r.1 as i64).sum();
    assert_eq!(before, 3360, "emitted before reversal");
    assert!(
        rows.iter().any(|r| r.0 > 60.0 && r.1 < 0),
        "reversal must emit in the new direction: {rows:?}"
    );
}

#[test]
fn coast_brake_during_ring_drain_drops_reversal_and_stops_old_motion() {
    // P1-3: `coast_brake_on_reversal` was inside the `has_active` branch, so
    // a reversal arriving during a finished-but-draining ring batch skipped
    // the brake entirely. With the brake the old motion must stop at the
    // event and the reversal event is dropped (no output after it).
    let dt = 1000.0 / 120.0;

    // Legacy Fine, T=50, am=1, 12000 delta -> 14400 px at 480/frame.
    // 26 frames x 480 = 12480 emitted by 216.67 ms; the reverse -120 arrives
    // at 220 ms (gap 220 >= 160 ms coast-brake threshold).
    let mut brake = default_settings();
    brake.motion_options.precision = Precision::Unit;
    brake.animation_time_ms = 50.0;
    brake.acceleration_max = 1.0;
    brake.coast_brake_on_reversal = true;
    let brake_eff = effective(&brake);
    let (rows, total, pending) = run_eff(&brake_eff, &[(0.0, 12000.0), (220.0, -120.0)], dt, 800);
    assert!(!pending, "brake drain pending: rows={rows:?}");
    assert_eq!(total, 12480, "brake stops the old motion at 220 ms");
    assert_eq!(rows.len(), 26, "no output at/after the dropped reversal");
    assert!(
        rows.iter().all(|r| r.0 <= 216.7 && r.1 == 480),
        "brake rows: {rows:?}"
    );

    // Same events without the brake: cancel the remaining 1920 and emit the
    // -144 reversal -> 12480 - 144 = 12336.
    let mut no_brake = brake.clone();
    no_brake.coast_brake_on_reversal = false;
    let no_brake_eff = effective(&no_brake);
    let (rows, total, pending) =
        run_eff(&no_brake_eff, &[(0.0, 12000.0), (220.0, -120.0)], dt, 800);
    assert!(!pending, "no-brake drain pending: rows={rows:?}");
    assert_eq!(
        total, 12336,
        "without brake the remainder cancels and reverses"
    );
    assert_no_old_direction_after(&rows, 220.0, 1, "no-brake drain reversal");

    // Cap drain variant: Pulse Fine, T=260, cap 600, am=1, 10 notches ->
    // 1440 px; natural eased demand limited by the 5 px/frame cap emits 543 px
    // by 1000 ms. Reversal at 1000 ms (gap 1000 >= 160) with coast brake ->
    // dropped, total stays 543; without the brake -> cancel the remainder and
    // emit -144 -> 399.
    let mut pulse = stock_v4_physics_settings();
    pulse.animation_time_ms = 260.0;
    pulse.acceleration_max = 1.0;
    pulse.max_speed_px_s = Some(600.0);
    pulse.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    pulse.easing_mode = EasingMode::Pulse;
    pulse.coast_brake_on_reversal = true;
    let pulse_eff = effective(&pulse);
    let events: Vec<(f64, f64)> = (0..10)
        .map(|i| (i as f64 * 50.0, 120.0))
        .chain([(1000.0, -120.0)])
        .collect();
    let (rows, total, pending) = run_eff(&pulse_eff, &events, dt, 3000);
    assert!(!pending, "pulse brake drain pending: rows={rows:?}");
    assert_eq!(total, 543, "brake drops the reversal during a cap drain");
    assert!(
        rows.iter().all(|r| r.0 < 1000.0 && r.1 > 0 && r.1 <= 6),
        "no output at/after the dropped reversal and cap envelope holds: {rows:?}"
    );

    let mut pulse_no_brake = pulse.clone();
    pulse_no_brake.coast_brake_on_reversal = false;
    let pulse_no_brake_eff = effective(&pulse_no_brake);
    let (rows, total, pending) = run_eff(&pulse_no_brake_eff, &events, dt, 3000);
    assert!(!pending, "pulse no-brake drain pending: rows={rows:?}");
    assert_eq!(total, 543 - 144, "no brake: cancel remainder, emit -144");
    assert_no_old_direction_after(&rows, 1000.0, 1, "pulse brake-off cap drain");
}

#[test]
fn whole_notch_same_frame_opposite_notches_cancel() {
    // P1-3: whole-notch single-notch segments are `short_legacy` (complete at
    // creation), and instant segments are complete immediately. A same-tick
    // opposite event used to see `has_active == false` and be appended to the
    // old batch with the old `batch_sign`, so +120 then -120 same tick emitted
    // +240. It must cancel the not-yet-emitted +120 and emit -120.
    let dt = 1000.0 / 120.0;
    let mut s = default_settings();
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::WholeNotch);
    assert!(!eff.instant);
    assert_eq!(eff.quantum, 120);

    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0), (1.0, -120.0)], dt, 200);
    assert!(!pending, "same-tick opposite pending: rows={rows:?}");
    assert_eq!(total, -120, "not-yet-emitted +120 is cancelled");
    assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![-120]);

    // Same direction still coalesces to 240.
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0), (1.0, 120.0)], dt, 200);
    assert!(!pending);
    assert_eq!(total, 240);
    assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![240]);

    // Next-tick reversal (the +120 already emitted) still nets zero.
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0), (10.0, -120.0)], dt, 200);
    assert!(!pending);
    assert_eq!(total, 0);
    assert_eq!(
        rows.iter().map(|r| r.1).collect::<Vec<_>>(),
        vec![120, -120]
    );
    assert_no_old_direction_after(&rows, 10.0, 1, "whole-notch next-tick reversal");
}

#[test]
fn short_legacy_q12_same_frame_opposite_cancels() {
    // P1-3: a Legacy q=12 segment whose distance is <= the quantum (here
    // delta 10 -> 12 px) is `short_legacy` and complete at creation. Same-tick
    // opposite events used to be summed with the old batch sign (+24); they
    // must cancel to -12.
    let dt = 1000.0 / 120.0;
    let s = default_settings(); // Legacy q=12
    let eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::Legacy);
    assert_eq!(eff.quantum, 12);

    let (rows, total, pending) = run_eff(&eff, &[(0.0, 10.0), (1.0, -10.0)], dt, 100);
    assert!(!pending, "short-legacy opposite pending: rows={rows:?}");
    assert_eq!(total, -12, "not-yet-emitted +12 cancels, emits -12");
    assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![-12]);

    // Same direction still sums: +12 + +12 = +24 (two quanta).
    let (rows, total, pending) = run_eff(&eff, &[(0.0, 10.0), (1.0, 10.0)], dt, 100);
    assert!(!pending);
    assert_eq!(total, 24);
    assert_eq!(rows.iter().map(|r| r.1).collect::<Vec<_>>(), vec![24]);
}

#[test]
#[allow(clippy::assertions_on_constants)] // pins the oracle-derived tail bounds
fn cap_drain_time_is_bounded_by_cap_times_tail_seconds() {
    // P2-6: with `max_speed_px_s` enabled the queued target is bounded by
    // `cap * MAX_CAP_TAIL_*_S` (on top of the unit bound), so a capped backlog
    // drains within the documented tail instead of minutes.
    //
    // Oracle-pinned floors for the constants (see their docs):
    //   * physics: hr_physics_cap1000_roll7x20_boost4 needs 12 184 units at
    //     cap 1000 px/s = 12.18 s before its last event;
    //   * ring: hr_legacy_cap1000_roll7x20_boost4 needs 30 029 units at cap
    //     1000 px/s = 30.03 s.
    // `speed_cap_floor_600_matches_oracle` (Physics rolling 12x-120@50 ms, cap
    // 600) needs 5 183 units = 8.64 s.
    assert!(
        MAX_CAP_TAIL_PHYSICS_S > 12.18,
        "physics cap tail must clear the 12.18 s oracle-pinned floor"
    );
    assert!(
        MAX_CAP_TAIL_RING_S > 30.03,
        "ring cap tail must clear the 30.03 s oracle-pinned floor"
    );
    let dt = 1000.0 / 120.0;

    // Physics (app default: 144/260/20/4, Fine, q=1) with cap 600: rolling
    // 120-unit wheel every 20 ms for 3 s. Pending is capped at
    // `600 * MAX_CAP_TAIL_PHYSICS_S`; the tail after the last input is bounded.
    let mut phys = stock_v4_physics_settings();
    phys.max_speed_px_s = Some(600.0);
    let phys_eff = effective(&phys);
    let last_phys = 149.0 * 20.0;
    let phys_events: Vec<(f64, f64)> = (0..150).map(|i| (i as f64 * 20.0, 120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut emitted_before_last = 0i64;
    let mut last_out = 0.0f64;
    let mut drained = false;
    for _ in 0..6000 {
        now += dt;
        let mut fired = false;
        while ei < phys_events.len() && phys_events[ei].0 <= now + 1e-9 {
            engine.on_wheel(
                Axis::Vertical,
                phys_events[ei].1,
                phys_events[ei].0,
                &phys_eff,
                InputSource::Wheel,
            );
            fired = true;
            ei += 1;
        }
        if fired && ei == phys_events.len() {
            emitted_before_last = total;
        }
        for o in engine.step(dt, now) {
            total += o.delta as i64;
            last_out = now;
        }
        if ei == phys_events.len() && !engine.has_pending() {
            drained = true;
            break;
        }
    }
    assert!(drained, "physics capped burst did not drain");
    let phys_limit = 600.0 * MAX_CAP_TAIL_PHYSICS_S;
    assert!(
        (total - emitted_before_last) as f64 <= phys_limit + 240.0,
        "physics capped drain queued {} px > cap*{MAX_CAP_TAIL_PHYSICS_S} = {phys_limit}",
        total - emitted_before_last
    );
    let phys_tail_s = (last_out - last_phys) / 1000.0;
    assert!(
        phys_tail_s <= MAX_CAP_TAIL_PHYSICS_S + 0.5,
        "physics capped tail {phys_tail_s:.2}s > bound"
    );
    assert!(
        std::iter::once(total - emitted_before_last).all(|q| (q as f64) <= 14_400.0 + 240.0),
        "physics pending bound"
    );

    // Ring (Pulse Fine, T=220, am=1, cap 600): rolling 120-unit wheel every
    // 10 ms for 5 s. The unit bound was 115 200 (192 s at 600 px/s); now the
    // time bound caps pending at `600 * MAX_CAP_TAIL_RING_S` (32 s) and the
    // burst must drain within that tail.
    let mut ring = stock_v4_physics_settings();
    ring.animation_time_ms = 220.0;
    ring.acceleration_max = 1.0;
    ring.max_speed_px_s = Some(600.0);
    ring.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    ring.easing_mode = EasingMode::Pulse;
    let ring_eff = effective(&ring);
    assert_eq!(ring_eff.engine_mode, EngineMode::Pulse);
    let last_ring = 499.0 * 10.0;
    let ring_events: Vec<(f64, f64)> = (0..500).map(|i| (i as f64 * 10.0, 120.0)).collect();
    let mut engine = ScrollEngine::new();
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut total = 0i64;
    let mut emitted_before_last = 0i64;
    let mut last_out = 0.0f64;
    let mut drained = false;
    for _ in 0..12000 {
        now += dt;
        let mut fired = false;
        while ei < ring_events.len() && ring_events[ei].0 <= now + 1e-9 {
            engine.on_wheel(
                Axis::Vertical,
                ring_events[ei].1,
                ring_events[ei].0,
                &ring_eff,
                InputSource::Wheel,
            );
            fired = true;
            ei += 1;
        }
        if fired && ei == ring_events.len() {
            emitted_before_last = total;
        }
        for o in engine.step(dt, now) {
            total += o.delta as i64;
            last_out = now;
        }
        if ei == ring_events.len() && !engine.has_pending() {
            drained = true;
            break;
        }
    }
    assert!(drained, "ring capped burst did not drain");
    let ring_limit = 600.0 * MAX_CAP_TAIL_RING_S;
    assert!(
        (total - emitted_before_last) as f64 <= ring_limit + 240.0,
        "ring capped drain queued {} px > cap*{MAX_CAP_TAIL_RING_S} = {ring_limit}",
        total - emitted_before_last
    );
    assert!(
        total <= 25_000,
        "ring capped total {total} should be far below the old 115200-unit bound"
    );
    let ring_tail_s = (last_out - last_ring) / 1000.0;
    assert!(
        ring_tail_s <= MAX_CAP_TAIL_RING_S + 0.5,
        "ring capped tail {ring_tail_s:.2}s > bound"
    );
}

// -----------------------------------------------------------------------
// Audit 2026-12-31 F6/F7/F8: reusable step buffer, unified animation-time
// contract and non-finite-duration guard.
// -----------------------------------------------------------------------

#[test]
fn step_into_reuses_buffer_and_matches_step() {
    // F6: `step()` allocates a fresh Vec per emitting frame; `step_into()`
    // writes into a caller-reused buffer. Both must produce identical output,
    // `step_into` must clear stale contents first, and the buffer must keep
    // its capacity across frames/events.
    let dt = 1000.0 / 120.0;
    let eff = effective(&stock_v4_physics_settings()); // Physics Fine
    let events: Vec<(f64, f64)> = (0..8).map(|i| (i as f64 * 30.0, 120.0)).collect();
    let mut via_step = ScrollEngine::new();
    let mut via_into = ScrollEngine::new();
    let mut buf: Vec<EngineOutput> = Vec::with_capacity(4);
    let mut ei = 0usize;
    let mut now = 0.0;
    let mut rows_step = Vec::new();
    let mut rows_into = Vec::new();
    for _ in 0..400 {
        now += dt;
        while ei < events.len() && events[ei].0 <= now + 1e-9 {
            let (at, delta) = events[ei];
            via_step.on_wheel(Axis::Vertical, delta, at, &eff, InputSource::Wheel);
            via_into.on_wheel(Axis::Vertical, delta, at, &eff, InputSource::Wheel);
            ei += 1;
        }
        let out = via_step.step(dt, now);
        // Leftover sentinel from the previous frame: step_into must clear it
        // rather than append to it.
        buf.push(EngineOutput {
            axis: Axis::Horizontal,
            delta: 999,
        });
        via_into.step_into(dt, now, &mut buf);
        assert_eq!(out, buf, "step vs step_into at {now}");
        rows_step.extend(out.iter().copied());
        rows_into.extend(buf.iter().copied());
        if ei == events.len() && !via_step.has_pending() && !via_into.has_pending() {
            break;
        }
    }
    assert_eq!(rows_step, rows_into);
    assert!(!rows_step.is_empty(), "scenario must emit");
    assert_eq!(
        buf.capacity(),
        4,
        "reused buffer must not grow past the 2-axis capacity"
    );

    // Both axes in one step: vertical then horizontal order, stale contents
    // cleared, and equal to `step()`.
    let mut eng = ScrollEngine::new();
    eng.on_wheel(Axis::Vertical, 120.0, 0.0, &eff, InputSource::Wheel);
    eng.on_wheel(Axis::Horizontal, -120.0, 0.0, &eff, InputSource::Wheel);
    let mut buf = vec![EngineOutput {
        axis: Axis::Vertical,
        delta: 7,
    }];
    eng.step_into(dt, dt, &mut buf);
    assert_eq!(buf.len(), 2, "both axes emit: {buf:?}");
    assert_eq!(buf[0].axis, Axis::Vertical);
    assert_eq!(buf[1].axis, Axis::Horizontal);
    assert!(buf[0].delta > 0 && buf[1].delta < 0);
    let mut eng2 = ScrollEngine::new();
    eng2.on_wheel(Axis::Vertical, 120.0, 0.0, &eff, InputSource::Wheel);
    eng2.on_wheel(Axis::Horizontal, -120.0, 0.0, &eff, InputSource::Wheel);
    assert_eq!(eng2.step(dt, dt), buf);
}

#[test]
fn animation_time_contract_matches_sanitize_and_engine() {
    // F7: `sanitize` (global/profile/device), the engine boundary and the UI
    // sliders share one `animation_time_ms` contract: 10..=2000 ms, with a
    // finite 220 ms fallback for NaN/±inf. The engine clamp to 10..=2000 is
    // oracle-pinned (`legacy_time_T1_clamped_to_10` -> 10,
    // `legacy_time_T3000_clamped_to_2000` -> 2000), so the persisted range is
    // widened to match rather than narrowing the engine.
    assert_eq!(MIN_ANIMATION_TIME_MS, 10.0);
    assert_eq!(MAX_ANIMATION_TIME_MS, 2000.0);
    let values = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -5.0,
        0.0,
        1.0,
        9.9,
        10.0,
        49.9,
        50.0,
        220.0,
        260.0,
        1356.0,
        1500.0,
        1500.1,
        2000.0,
        2000.1,
        3000.0,
        1e9,
    ];
    for v in values {
        let expected = sanitize_animation_time_ms(v);
        assert!(expected.is_finite(), "v={v} -> {expected}");
        assert!(
            (MIN_ANIMATION_TIME_MS..=MAX_ANIMATION_TIME_MS).contains(&expected),
            "v={v} -> {expected} outside contract"
        );
        // Global field.
        let mut s = stock_v4_physics_settings();
        s.animation_time_ms = v;
        s.sanitize();
        assert_eq!(s.animation_time_ms, expected, "global sanitize v={v}");
        // Profile field and device override use the same helper.
        let mut ps = stock_v4_physics_settings();
        let mut profile = ScrollProfile::default();
        profile.id = "p".into();
        profile.name = "P".into();
        profile.animation_time_ms = v;
        ps.profiles.push(profile);
        let mut device = DeviceProfile::default();
        device.device_key = "vid_0001".into();
        device.animation_time_ms = Some(v);
        ps.device_profiles.push(device);
        ps.sanitize();
        assert_eq!(
            ps.profiles[0].animation_time_ms, expected,
            "profile sanitize v={v}"
        );
        assert_eq!(
            ps.device_profiles[0].animation_time_ms,
            Some(expected),
            "device sanitize v={v}"
        );
    }
    // Non-finite falls back to 220 ms (same value as the old sanitize
    // fallback), finite in-range values pass through bit-exactly.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(sanitize_animation_time_ms(bad), 220.0);
    }
    for v in [
        10.0, 50.0, 100.0, 220.0, 260.0, 550.0, 1356.0, 1500.0, 2000.0,
    ] {
        assert_eq!(sanitize_animation_time_ms(v), v, "in-range v={v}");
    }
    // 1500 ms and 2000 ms are both now persistable (previously 1500.1..2000
    // was clamped to 1500 by sanitize while the engine ran 2000).
    for v in [1500.1, 1600.0, 2000.0] {
        let mut s = stock_v4_physics_settings();
        s.animation_time_ms = v;
        s.sanitize();
        assert_eq!(s.animation_time_ms, v, "v={v} must survive sanitize");
    }
}

#[test]
fn non_finite_animation_time_does_not_stick_pending_and_matches_fallback() {
    // F8: a hand-built `EffectiveConfig` with NaN/±inf `animation_time_ms`
    // used to poison the Physics integrator (`pos=NaN`, Exp phase ~5 days,
    // steps emit nothing, `has_pending()` stuck forever). The engine boundary
    // falls back to the same finite 220 ms default as `sanitize`, so the trace
    // must be identical to T=220 and every mode must drain.
    let dt = 1000.0 / 120.0;

    let mut pulse_s = default_settings();
    pulse_s.easing_mode = EasingMode::Pulse;
    pulse_s.motion_options.precision = Precision::Unit;
    let mut whole_s = default_settings();
    whole_s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let mut adaptive_s = default_settings();
    adaptive_s.easing_mode = EasingMode::Pulse;
    adaptive_s.motion_options.precision = Precision::Unit;
    adaptive_s.motion_options.adaptive = true;
    let configs: Vec<(&str, EffectiveConfig, i32)> = vec![
        ("physics", effective(&stock_v4_physics_settings()), 144),
        ("legacy-q12", effective(&default_settings()), 144),
        ("pulse-fine", effective(&pulse_s), 144),
        ("whole-notch", effective(&whole_s), 120),
        ("adaptive", effective(&adaptive_s), 144),
    ];
    for (name, base, expected_total) in configs {
        let mut control = base.clone();
        control.animation_time_ms = 220.0;
        let (rows_220, total_220, pending_220) = run_eff(&control, &[(0.0, 120.0)], dt, 4000);
        assert!(!pending_220, "{name} T=220 control pending");
        assert_eq!(total_220, expected_total, "{name} T=220 total");
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut eff = base.clone();
            eff.animation_time_ms = bad;
            let (rows, total, pending) = run_eff(&eff, &[(0.0, 120.0)], dt, 4000);
            assert!(
                !pending,
                "{name} T={bad}: has_pending must clear; rows={rows:?}"
            );
            assert_eq!(total, expected_total, "{name} T={bad} total");
            assert_eq!(
                rows, rows_220,
                "{name} T={bad}: non-finite fallback must be bit-identical to T=220"
            );
        }
    }

    // Finite out-of-range values clamp to the oracle-pinned range ends and
    // still drain: T=1 behaves as T=10, T=3000 behaves as T=2000.
    let physics = effective(&stock_v4_physics_settings());
    let run_t = |t: f64| {
        let mut eff = physics.clone();
        eff.animation_time_ms = t;
        run_eff(&eff, &[(0.0, 120.0)], dt, 4000)
    };
    let (rows_10, total_10, pending_10) = run_t(10.0);
    let (rows_1, total_1, pending_1) = run_t(1.0);
    assert!(!pending_10 && !pending_1, "T=10/T=1 must drain");
    assert_eq!(
        (rows_1, total_1),
        (rows_10, total_10),
        "T=1 must clamp to T=10"
    );
    let (rows_2000, total_2000, pending_2000) = run_t(2000.0);
    let (rows_3000, total_3000, pending_3000) = run_t(3000.0);
    assert!(!pending_2000 && !pending_3000, "T=2000/T=3000 must drain");
    assert_eq!(rows_3000, rows_2000, "T=3000 must clamp to T=2000");
    assert_eq!(total_3000, total_2000);
    // Larger than the old sanitize clamp (1500) must not leak into the
    // engine: in a ring mode the duration is used directly, so T=2000 differs
    // from T=1500 and still drains (Physics saturates at T>=1000 via
    // `t_eff <= 1.0`, which is unchanged oracle behaviour).
    let ring = effective(&default_settings());
    let run_ring_t = |t: f64| {
        let mut eff = ring.clone();
        eff.animation_time_ms = t;
        run_eff(&eff, &[(0.0, 120.0)], dt, 4000)
    };
    let (ring_1500, ring_total_1500, ring_pending_1500) = run_ring_t(1500.0);
    let (ring_2000, ring_total_2000, ring_pending_2000) = run_ring_t(2000.0);
    assert!(!ring_pending_1500 && !ring_pending_2000);
    assert_eq!(ring_total_1500, 144);
    assert_eq!(ring_total_2000, 144);
    assert_ne!(
        ring_2000, ring_1500,
        "T=2000 must not be clamped to the old sanitize 1500"
    );
    let (ring_10, _, _) = run_ring_t(10.0);
    let (ring_1, _, ring_pending_1) = run_ring_t(1.0);
    assert!(!ring_pending_1);
    assert_eq!(ring_1, ring_10, "ring T=1 must clamp to T=10");
    let (ring_3000, _, ring_pending_3000) = run_ring_t(3000.0);
    assert!(!ring_pending_3000);
    assert_eq!(ring_3000, ring_2000, "ring T=3000 must clamp to T=2000");
}

// -----------------------------------------------------------------------
// Audit r2 fixes (2026-12-31): zero-target physics state, mid-batch quantum
// change, saturated-cap reversal, negative ring retraction, HighRes+cap,
// large-dt cap drain.
// -----------------------------------------------------------------------

#[test]
fn zero_target_physics_state_does_not_flip_same_tick_follow_up() {
    let dt = 1000.0 / 120.0;

    // Physics q=12 (profile default precision Legacy + Physics). A HighRes
    // / Touchpad delta whose target rounds to zero (< 6 units) leaves a done
    // PhysState; a same-tick opposite event must start a fresh batch in its
    // own direction (audit r2 C1) instead of retargeting the stale sign.
    let mut s12 = stock_v4_physics_settings();
    s12.step_size_px = 144.0;
    s12.animation_time_ms = 220.0;
    s12.acceleration_max = 1.0;
    s12.max_velocity = 20.0;
    s12.motion_options = MotionOptions {
        precision: Precision::Legacy,
        physics: true,
        ..MotionOptions::default()
    };
    let q12 = effective(&s12);
    assert_eq!(q12.engine_mode, EngineMode::Physics);
    assert_eq!(q12.quantum, 12);

    // -1 HighRes (D=1.2 -> q12 target 0) then +120 Wheel in the same tick.
    let (rows, total, pending) = run_mixed_events(
        &[&q12, &q12],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, -1.0), (0.0, 120.0)],
        dt,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(
        total, 144,
        "same-tick follow-up must scroll +144; rows={rows:?}"
    );
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");

    // Symmetric: +1 HighRes then -120 Wheel.
    let (rows, total, pending) = run_mixed_events(
        &[&q12, &q12],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, 1.0), (0.0, -120.0)],
        dt,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(total, -144, "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 < 0), "rows={rows:?}");

    // Control: the same events one tick apart were already handled correctly.
    let (_, total, pending) = run_mixed_events(
        &[&q12, &q12],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, -1.0), (10.0, 120.0)],
        dt,
        100,
    );
    assert!(!pending);
    assert_eq!(total, 144);

    // Touchpad small delta (-4 -> D=4.8 -> target 0) then wheel notch.
    let (rows, total, pending) = run_mixed_events(
        &[&q12, &q12],
        &[InputSource::Touchpad, InputSource::Wheel],
        &[(0.0, -4.0), (0.0, 120.0)],
        dt,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(total, 144, "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");

    // Adaptive q=12: HighRes tiny event promotes to Physics; the same-tick
    // Wheel follow-up must still go in its own (positive) direction.
    let mut sad = s12.clone();
    sad.motion_options.physics = false;
    sad.motion_options.adaptive = true;
    let adaptive = effective(&sad);
    assert_eq!(adaptive.engine_mode, EngineMode::Adaptive);
    assert_eq!(adaptive.quantum, 12);
    let (rows, total, pending) = run_mixed_events(
        &[&adaptive, &adaptive],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, -1.0), (0.0, 120.0)],
        dt,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(total, 144, "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");

    // Physics q=1: +1 HighRes at step 50 gives D=0.4167 (< 0.5 -> target 0);
    // a same-tick -120 wheel notch must scroll -50, not +50.
    let mut s1 = stock_v4_physics_settings();
    s1.step_size_px = 50.0;
    s1.animation_time_ms = 50.0;
    s1.acceleration_max = 4.0;
    s1.max_velocity = 20.0;
    s1.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: true,
        ..MotionOptions::default()
    };
    let q1 = effective(&s1);
    assert_eq!(q1.engine_mode, EngineMode::Physics);
    assert_eq!(q1.quantum, 1);
    let (rows, total, pending) = run_mixed_events(
        &[&q1, &q1],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, 1.0), (0.0, -120.0)],
        50.0,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(total, -50, "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 < 0), "rows={rows:?}");

    // Adaptive q=1: same tiny-then-opposite sequence (first event goes to the
    // Physics path, the Wheel follow-up defers to the ring path).
    let mut s1a = s1.clone();
    s1a.motion_options.physics = false;
    s1a.motion_options.adaptive = true;
    let a1 = effective(&s1a);
    assert_eq!(a1.engine_mode, EngineMode::Adaptive);
    assert_eq!(a1.quantum, 1);
    let (rows, total, pending) = run_mixed_events(
        &[&a1, &a1],
        &[InputSource::HighResWheel, InputSource::Wheel],
        &[(0.0, 1.0), (0.0, -120.0)],
        50.0,
        100,
    );
    assert!(!pending, "rows={rows:?}");
    assert_eq!(total, -50, "rows={rows:?}");
    assert!(rows.iter().all(|r| r.1 < 0), "rows={rows:?}");
}

#[test]
fn quantum_change_mid_physics_batch_does_not_stick_pending() {
    // q 1 -> 12: a Physics batch started under Fine precision is followed by a
    // tiny Legacy/Twelve-precision event in its pre-done window. The new
    // 12-unit rounding would put `final_magnitude` (144) below the already
    // emitted amount (147); the committed target must be raised to the next
    // quantum multiple so `has_pending()` can clear (audit r2 C2).
    let mut q1s = stock_v4_physics_settings();
    q1s.step_size_px = 144.0;
    q1s.animation_time_ms = 260.0;
    q1s.acceleration_max = 4.0;
    q1s.max_velocity = 20.0;
    q1s.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: true,
        ..MotionOptions::default()
    };
    let mut q12s = q1s.clone();
    q12s.motion_options.precision = Precision::Twelve;
    let q1 = effective(&q1s);
    let q12 = effective(&q12s);
    assert_eq!((q1.engine_mode, q1.quantum), (EngineMode::Physics, 1));
    assert_eq!((q12.engine_mode, q12.quantum), (EngineMode::Physics, 12));

    let dt = 4.0;
    let mut eng = ScrollEngine::new();
    let mut now = 0.0;
    let mut total = 0i32;
    let mut sent_at = None;
    let mut rows: Vec<(f64, i32)> = Vec::new();
    eng.on_wheel(Axis::Vertical, 123.0, 0.0, &q1, InputSource::Wheel);
    for _ in 0..200 {
        now += dt;
        if sent_at.is_none() && total >= 147 && eng.has_pending() {
            eng.on_wheel(Axis::Vertical, 1.0, now, &q12, InputSource::HighResWheel);
            sent_at = Some(now);
        }
        for o in eng.step(dt, now) {
            total += o.delta;
            rows.push((now, o.delta));
        }
        if sent_at.is_some() && !eng.has_pending() {
            break;
        }
    }
    assert!(sent_at.is_some(), "test must hit the pre-done window");
    assert!(
        !eng.has_pending(),
        "q 1->12 left pending stuck; rows={rows:?}"
    );
    assert_eq!(
        total, 156,
        "committed target rounds up to a 12-unit multiple"
    );
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");

    // Same transition with am=1: +124 -> target 148.8, q1 final 149; emitted
    // reaches 148 while still active; q12 follow-up D=1.2 -> raw target 150
    // rounds to 144 < 148, so the committed target is raised to 156.
    let mut r1s = stock_v4_physics_settings();
    r1s.step_size_px = 144.0;
    r1s.animation_time_ms = 220.0;
    r1s.acceleration_max = 1.0;
    r1s.max_velocity = 20.0;
    r1s.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: true,
        ..MotionOptions::default()
    };
    let mut r12s = r1s.clone();
    r12s.motion_options.precision = Precision::Twelve;
    let e1 = effective(&r1s);
    let e12 = effective(&r12s);
    assert_eq!((e1.engine_mode, e1.quantum), (EngineMode::Physics, 1));
    assert_eq!((e12.engine_mode, e12.quantum), (EngineMode::Physics, 12));

    let dt = 4.0;
    let mut eng = ScrollEngine::new();
    let mut total = 0i32;
    let mut sent = false;
    let mut rows: Vec<(f64, i32)> = Vec::new();
    eng.on_wheel(Axis::Vertical, 124.0, 0.0, &e1, InputSource::Wheel);
    for i in 0..400 {
        let now = (i as f64 + 1.0) * dt;
        if !sent && total == 148 && eng.has_pending() {
            eng.on_wheel(Axis::Vertical, 1.0, now, &e12, InputSource::HighResWheel);
            sent = true;
        }
        for o in eng.step(dt, now) {
            total += o.delta;
            rows.push((now, o.delta));
        }
        if sent && !eng.has_pending() {
            break;
        }
    }
    assert!(sent, "am=1 q=1 batch must emit 148 while still active");
    assert!(
        !eng.has_pending(),
        "q 1->12 (am=1) left pending stuck; rows={rows:?}"
    );
    assert_eq!(
        total, 156,
        "committed target rounds up to a 12-unit multiple"
    );
    assert!(rows.iter().all(|r| r.1 > 0), "rows={rows:?}");
}

#[test]
fn reversal_at_cap_saturation_keeps_full_reverse_travel() {
    let dt = 1000.0 / 120.0;

    // Ring Pulse Fine, cap 600 (pending bound 600 * 32 = 19 200): 500 forward
    // notches saturate the bound; the first reverse notch must still travel
    // its full -144 after cancelling the backlog (audit r2 C3).
    let mut pulse = stock_v4_physics_settings();
    pulse.animation_time_ms = 220.0;
    pulse.acceleration_max = 1.0;
    pulse.max_speed_px_s = Some(600.0);
    pulse.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    pulse.easing_mode = EasingMode::Pulse;
    let pulse_eff = effective(&pulse);
    assert_eq!(pulse_eff.engine_mode, EngineMode::Pulse);
    assert_eq!(pulse_eff.quantum, 1);

    let mut ring_events: Vec<(f64, f64)> = (0..500).map(|i| (i as f64 * 10.0, 120.0)).collect();
    ring_events.push((5000.0, -120.0));
    let (rows, total, pending) = run_eff(&pulse_eff, &ring_events, dt, 2000);
    assert!(!pending, "ring cap-drain reversal pending");
    let first_neg = rows
        .iter()
        .position(|r| r.1 < 0)
        .expect("reverse notch emits");
    let after: i32 = rows[first_neg..].iter().map(|r| r.1).sum();
    let before: i32 = rows[..first_neg].iter().map(|r| r.1).sum();
    assert_eq!(after, -144, "reverse notch after saturated ring cap drain");
    assert!(rows[first_neg..].iter().all(|r| r.1 < 0));
    assert!(rows[..first_neg].iter().all(|r| r.1 > 0));
    assert_eq!(total, before + after);

    // Same-tick variant: the reverse event is processed in the same step as
    // the last forward notch (no drain between them).
    let mut same_tick_events: Vec<(f64, f64)> =
        (0..500).map(|i| (i as f64 * 10.0, 120.0)).collect();
    same_tick_events.push((4991.0, -120.0));
    let (rows, _, pending) = run_eff(&pulse_eff, &same_tick_events, dt, 2000);
    assert!(!pending);
    let first_neg = rows
        .iter()
        .position(|r| r.1 < 0)
        .expect("same-tick reverse emits");
    let after: i32 = rows[first_neg..].iter().map(|r| r.1).sum();
    assert_eq!(
        after, -144,
        "same-tick reverse after saturated ring cap drain"
    );
    assert!(rows[first_neg..].iter().all(|r| r.1 < 0));

    // Physics default, cap 600 (pending bound 600 * 13 = 7800): 200 forward
    // notches saturate; the reverse -120 (unaccelerated after reset_burst)
    // must emit its full -144.
    let mut phys = stock_v4_physics_settings();
    phys.max_speed_px_s = Some(600.0);
    let phys_eff = effective(&phys);
    assert_eq!(phys_eff.engine_mode, EngineMode::Physics);
    let mut phys_events: Vec<(f64, f64)> = (0..200).map(|i| (i as f64 * 20.0, 120.0)).collect();
    phys_events.push((4000.0, -120.0));
    let (rows, _, pending) = run_eff(&phys_eff, &phys_events, dt, 2000);
    assert!(!pending, "physics cap-drain reversal pending");
    let first_neg = rows
        .iter()
        .position(|r| r.1 < 0)
        .expect("reverse notch emits");
    let after: i32 = rows[first_neg..].iter().map(|r| r.1).sum();
    assert_eq!(
        after, -144,
        "reverse notch after saturated physics cap drain"
    );
    assert!(rows[first_neg..].iter().all(|r| r.1 < 0));
    assert!(rows[..first_neg].iter().all(|r| r.1 > 0));
}

#[test]
fn negative_ring_batches_do_not_overshoot_and_retract() {
    let dt = 1000.0 / 120.0;

    // q=1 ring batch whose total target rounds to zero (D=0.42): the old
    // `remaining >= 0` clamp let `n=-1` through, emitting -1 and retracting +1
    // at the end of the animation (audit r2 C4). It must emit nothing.
    let mut s = stock_v4_physics_settings();
    s.animation_time_ms = 220.0;
    s.acceleration_max = 1.0;
    s.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    let mut eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::Legacy);
    assert_eq!(eff.quantum, 1);
    eff.speed_scale = 0.35; // Alt precision multiplier (routing folds it here)
    let (rows, total, pending) = run_mixed_events(
        &[&eff],
        &[InputSource::HighResWheel],
        &[(0.0, -1.0)],
        dt,
        100,
    );
    assert!(!pending);
    assert!(
        rows.is_empty(),
        "tiny negative q=1 batch must not emit; rows={rows:?}"
    );
    assert_eq!(total, 0);
    // Positive control stays empty as well.
    let (rows, total, pending) = run_mixed_events(
        &[&eff],
        &[InputSource::HighResWheel],
        &[(0.0, 1.0)],
        dt,
        100,
    );
    assert!(!pending && rows.is_empty() && total == 0);

    // Pulse q=1, step 10: D=0.083 -> target 0; must not emit -1 then +1.
    let mut p = stock_v4_physics_settings();
    p.step_size_px = 10.0;
    p.animation_time_ms = 100.0;
    p.acceleration_max = 1.0;
    p.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    p.easing_mode = EasingMode::Pulse;
    let peff = effective(&p);
    assert_eq!((peff.engine_mode, peff.quantum), (EngineMode::Pulse, 1));
    let (rows, total, pending) = run_mixed_events(
        &[&peff],
        &[InputSource::HighResWheel],
        &[(0.0, -1.0)],
        dt,
        100,
    );
    assert!(!pending);
    assert!(
        rows.is_empty(),
        "tiny negative Pulse batch must not emit; rows={rows:?}"
    );
    assert_eq!(total, 0);

    // WholeNotch + high-res grab grace drain in the negative direction: the
    // 300-unit grace segment rounds to a 240-unit target (q=120), so the old
    // clamp emitted an extra -120 past the target and retracted +120 at the
    // end (audit r2 C4). Every row after the last positive input must stay
    // non-positive and the total must match the negative rows.
    let mut w = stock_v4_physics_settings();
    w.step_size_px = 500.0;
    w.animation_time_ms = 1500.0;
    w.acceleration_max = 4.0;
    w.max_velocity = 20.0;
    w.tail_to_head_ratio = 1.0;
    w.easing_mode = EasingMode::QuinticOut;
    w.animation_easing = true;
    w.motion_options = MotionOptions {
        precision: Precision::Legacy,
        ..MotionOptions::default()
    };
    w.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    w.coast_brake_on_reversal = true;
    w.high_res_soft_knee_boost = 4.0;
    w.high_res_grab_grace_ms = 10.0;
    w.screen_span_scale = true;
    let weff = effective(&w);
    assert_eq!(weff.engine_mode, EngineMode::WholeNotch);
    assert_eq!(weff.quantum, 120);
    let sources = [
        InputSource::HighResWheel,
        InputSource::Wheel,
        InputSource::Wheel,
        InputSource::Wheel,
        InputSource::Wheel,
        InputSource::HighResWheel,
        InputSource::Wheel,
        InputSource::Touchpad,
        InputSource::HighResWheel,
        InputSource::HighResWheel,
        InputSource::HighResWheel,
        InputSource::HighResWheel,
    ];
    let events = [
        (0.0, 30.0),
        (25.0, 30.0),
        (50.0, 120.0),
        (100.0, -120.0),
        (100.0, 120.0),
        (110.0, 5000.0),
        (113.0, -120.0),
        (113.0, -10.0),
        (138.0, -360.0),
        (163.0, -120.0),
        (188.0, -60.0),
        (204.0, -5.0),
    ];
    let (rows, total, pending) = run_mixed_events(&[&weff], &sources, &events, dt, 1200);
    assert!(!pending, "whole-notch grace drain pending; rows={rows:?}");
    assert_eq!(
        total, -720,
        "negative whole-notch grace total; rows={rows:?}"
    );
    assert!(
        rows.iter().filter(|r| r.0 > 100.0 + 1e-9).all(|r| r.1 <= 0),
        "no positive retraction after the negative batch: rows={rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.0 > 100.0 + 1e-9),
        "negative tail must emit; rows={rows:?}"
    );
    // Control without the grab grace: the full negative target drains with no
    // positive rows either.
    let mut w0 = w.clone();
    w0.high_res_grab_grace_ms = 0.0;
    let w0eff = effective(&w0);
    let (rows, total, pending) = run_mixed_events(&[&w0eff], &sources, &events, dt, 1200);
    assert!(!pending);
    assert_eq!(total, -5280);
    assert!(
        rows.iter().filter(|r| r.0 > 100.0 + 1e-9).all(|r| r.1 < 0),
        "grace=0 control must stay negative: rows={rows:?}"
    );
}

#[test]
fn high_res_stream_under_cap_keeps_queued_travel() {
    // 300 HighRes events (delta 60 every 10 ms) under cap 600: the cap-derived
    // pending bound (19 200 = 32 s) must be applied by clamping like Wheel
    // input, not by the oracle overflow guard resetting the axis and dropping
    // the queued travel (audit r2 C5). Before the fix this emitted only 2 383
    // units and stopped at ~4.1 s; now it keeps the full capped backlog like
    // the equivalent Wheel stream (20 990 units, last output ~35.1 s).
    let mut s = stock_v4_physics_settings();
    s.animation_time_ms = 220.0;
    s.acceleration_max = 1.0;
    s.max_speed_px_s = Some(600.0);
    s.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    s.easing_mode = EasingMode::Pulse;
    let eff = effective(&s);
    assert_eq!((eff.engine_mode, eff.quantum), (EngineMode::Pulse, 1));

    let dt = 1000.0 / 120.0;
    let events: Vec<(f64, f64)> = (0..300).map(|i| (i as f64 * 10.0, 60.0)).collect();
    let sources: Vec<InputSource> = vec![InputSource::HighResWheel; events.len()];
    let (rows, total, pending) = run_mixed_events(&[&eff], &sources, &events, dt, 6000);
    assert!(!pending, "high-res capped stream pending");
    assert_eq!(
        total as i64, 20_990,
        "capped high-res stream must keep queued travel"
    );
    let last = rows.last().expect("stream emits").0;
    assert!(
        (34_000.0..36_000.0).contains(&last),
        "last output must be in the ~35.1 s capped tail, got {last}"
    );
    assert!(
        rows.iter().all(|r| r.1 > 0 && r.1 <= 5),
        "capped ring output stays within 5 units/frame: rows={:?}",
        &rows[..rows.len().min(8)]
    );

    // The oracle unit-bound overflow reset remains for streams exceeding the
    // 115 200-unit legacy limit: this smoke case with no cap never resets and
    // simply drains its raw demand.
    let mut s_nocap = s.clone();
    s_nocap.max_speed_px_s = None;
    let nocap = effective(&s_nocap);
    let small: Vec<(f64, f64)> = (0..20).map(|i| (i as f64 * 10.0, 60.0)).collect();
    let small_sources: Vec<InputSource> = vec![InputSource::HighResWheel; small.len()];
    let (_, total, pending) = run_mixed_events(&[&nocap], &small_sources, &small, dt, 2000);
    assert!(!pending);
    assert_eq!(
        total,
        20 * 72,
        "uncapped high-res demand is preserved exactly"
    );
}

#[test]
fn large_dt_cap_drain_does_not_overshoot_or_stick_pending() {
    // Adaptive q=12 batch reaching a done + speed-cap drain with dt=200 ms:
    // the cap step (120/frame) used to overshoot `final_magnitude` by one unit
    // and then stall forever with done=true and emitted != final (audit r2 C6).
    let mut s = stock_v4_physics_settings();
    s.step_size_px = 60.0;
    s.animation_time_ms = 50.0;
    s.acceleration_max = 1.0;
    s.max_velocity = 20.0;
    s.tail_to_head_ratio = 1.0;
    s.animation_easing = false;
    s.easing_mode = EasingMode::Pulse;
    s.motion_options = MotionOptions {
        precision: Precision::Legacy,
        physics: false,
        adaptive: true,
        detent_cadence: true,
        flick_momentum: false,
        ..MotionOptions::default()
    };
    s.max_speed_px_s = Some(600.0);
    s.high_res_soft_knee_boost = 2.0;
    s.high_res_grab_grace_ms = 500.0;
    s.screen_span_scale = true;
    let eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::Adaptive);
    assert_eq!(eff.quantum, 12);

    let events = [
        (0.0, -240.0, InputSource::HighResWheel),
        (220.0, -60.0, InputSource::Wheel),
        (242.0, -1200.0, InputSource::HighResWheel),
        (245.0, -5000.0, InputSource::Touchpad),
        (246.0, -120.0, InputSource::Wheel),
        (346.0, -600.0, InputSource::HighResWheel),
        (566.0, -2.0, InputSource::Wheel),
        (569.0, -5000.0, InputSource::Wheel),
    ];
    let times: Vec<(f64, f64)> = events.iter().map(|e| (e.0, e.1)).collect();
    let sources: Vec<InputSource> = events.iter().map(|e| e.2).collect();
    let (rows, total, pending) = run_mixed_events(&[&eff], &sources, &times, 200.0, 200);
    assert!(
        !pending,
        "large-dt capped drain must clear pending; rows={rows:?}"
    );
    assert_eq!(total, -6108, "large-dt capped drain total (q=12 multiple)");
    assert!(rows.iter().all(|r| r.1 < 0), "rows={rows:?}");
}

#[test]
fn mixed_cap_follow_up_bounds_pending_by_batch_cap() {
    // A ring batch opened under cap 1000 keeps `max_speed_cap = 1000`; a later
    // event from a cap-4000 config must be bounded by the *batch's* cap
    // (1000 * 32 = 32 000 units = 32 s), not by the newer event's cap (which
    // allowed 115 200 units = 115 s). Audit r2 C3/C5 mixed-cap follow-up.
    let mut a = stock_v4_physics_settings();
    a.step_size_px = 200.0;
    a.animation_time_ms = 50.0;
    a.acceleration_max = 4.0;
    a.max_velocity = 50.0;
    a.easing_mode = EasingMode::CubicOut;
    a.motion_options = MotionOptions {
        precision: Precision::Legacy,
        physics: false,
        detent_cadence: true,
        ..MotionOptions::default()
    };
    a.max_speed_px_s = Some(1000.0);
    a.coast_brake_on_reversal = true;
    a.high_res_soft_knee_boost = 2.0;
    a.high_res_grab_grace_ms = 500.0;
    a.screen_span_scale = true;
    let mut b = stock_v4_physics_settings();
    b.step_size_px = 200.0;
    b.animation_time_ms = 2000.0;
    b.acceleration_max = 10.0;
    b.max_velocity = 5.0;
    b.easing_mode = EasingMode::QuinticOut;
    b.motion_options = MotionOptions {
        precision: Precision::Legacy,
        physics: false,
        ..MotionOptions::default()
    };
    b.max_speed_px_s = Some(4000.0);
    b.high_res_grab_grace_ms = 100.0;
    b.screen_span_scale = true;
    let ca = effective(&a);
    let cb = effective(&b);
    assert_eq!(ca.engine_mode, EngineMode::Legacy);
    assert_eq!(cb.engine_mode, EngineMode::Legacy);

    let effs = [&ca, &cb, &ca, &cb];
    let sources = [
        InputSource::Wheel,
        InputSource::HighResWheel,
        InputSource::Wheel,
        InputSource::Wheel,
    ];
    let events = [(0.0, -120.0), (1.0, -2.0), (51.0, -5.0), (76.0, -5000.0)];
    // 17 000 steps * 2 ms = 34 s: the 32 s capped backlog drains, the old
    // 115 s tail would not.
    let (rows, total, pending) = run_mixed_events(&effs, &sources, &events, 2.0, 17_000);
    assert!(
        !pending,
        "mixed-cap backlog must drain within the batch cap tail"
    );
    assert_eq!(
        total, -32_064,
        "pending clamped to 32 000 units at cap 1000"
    );
    assert!(rows.iter().all(|r| r.1 < 0), "rows={rows:?}");
    let last = rows.last().expect("drain emits").0;
    assert!(
        (31_000.0..33_000.0).contains(&last),
        "drain tail should be ~32 s at cap 1000, got {last}"
    );
}

// -----------------------------------------------------------------------
// Regression tests for the 2027-01 core follow-up fixes:
// ring cap easing, sub-quantum phantom batches, whole-notch clamp rounding,
// and last_step_ms cleanup.
// -----------------------------------------------------------------------

#[test]
fn ring_speed_cap_limits_natural_eased_demand_for_single_detent() {
    // Legacy/Pulse single detent (q=1, T=220) must follow the easing curve
    // under a max-speed cap. Before the fix the non-all_finished cap block
    // drove output from the remaining target, so cap 4000 finished in 5
    // frames and cap 20000 in 1 frame instead of the uncapped 18/24 frames at
    // 225 ms.
    let dt = 1000.0 / 120.0;
    for (name, easing, expected_engine, uncapped_len) in [
        (
            "legacy",
            EasingMode::QuinticOut,
            EngineMode::Legacy,
            18usize,
        ),
        ("pulse", EasingMode::Pulse, EngineMode::Pulse, 24usize),
    ] {
        let mut s = stock_v4_physics_settings();
        s.step_size_px = 144.0;
        s.animation_time_ms = 220.0;
        s.acceleration_max = 1.0;
        s.motion_options = MotionOptions {
            precision: Precision::Unit,
            physics: false,
            adaptive: false,
            ..MotionOptions::default()
        };
        s.easing_mode = easing;
        let base_eff = effective(&s);
        assert_eq!(base_eff.engine_mode, expected_engine);
        assert_eq!(base_eff.quantum, 1);
        let (uncapped_rows, uncapped_total, pending) =
            run_eff(&base_eff, &[(0.0, -120.0)], dt, 400);
        assert!(!pending, "{name} uncapped pending");
        assert_eq!(uncapped_total, -144, "{name} uncapped total");
        assert_eq!(uncapped_rows.len(), uncapped_len, "{name} uncapped rows");
        assert!(
            (uncapped_rows.last().unwrap().0 - 225.0).abs() < 1e-6,
            "{name} uncapped duration: {uncapped_rows:?}"
        );

        // Caps above the natural peak per-frame demand must produce the exact
        // uncapped rows (not a cap-rate burst).
        for cap in [4000.0, 20000.0] {
            let mut eff = base_eff.clone();
            eff.max_speed_px_s = Some(cap);
            let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], dt, 400);
            assert!(!pending, "{name} cap {cap} pending");
            assert_eq!(total, -144, "{name} cap {cap} total");
            assert_eq!(
                rows, uncapped_rows,
                "{name} cap {cap} must follow easing rows (duration/shape)"
            );
        }

        // Cap 600 binds and stretches the motion; output stays inside the
        // cap envelope and drains the remainder.
        let mut eff = base_eff.clone();
        eff.max_speed_px_s = Some(600.0);
        let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], dt, 400);
        assert!(!pending, "{name} cap 600 pending");
        assert_eq!(total, -144, "{name} cap 600 total");
        let (expected_len, expected_last) = if expected_engine == EngineMode::Pulse {
            (45usize, 400.0)
        } else {
            (43usize, 1300.0 / 3.0)
        };
        assert_eq!(rows.len(), expected_len, "{name} cap 600 row count");
        assert!(
            (rows.last().unwrap().0 - expected_last).abs() < 1e-3,
            "{name} cap 600 last={}",
            rows.last().unwrap().0
        );
        assert!(
            rows.iter().all(|r| r.1 < 0 && r.1.abs() <= 6),
            "{name} cap 600 shape: {rows:?}"
        );
        // The first row is the natural eased demand capped (Legacy -5 vs
        // uncapped -26; Pulse starts with its eased -3 then cap -6).
        let prefix: Vec<i32> = rows.iter().take(4).map(|r| r.1).collect();
        let expected_prefix = if expected_engine == EngineMode::Pulse {
            vec![-3, -6, -5, -5]
        } else {
            vec![-5, -5, -5, -5]
        };
        assert_eq!(prefix, expected_prefix, "{name} cap 600 prefix");

        // Legacy q=12 (the default frozen settings precision) keeps the same
        // contract: high caps match uncapped rows, cap 600 drains later.
        let mut q12 = s.clone();
        q12.motion_options.precision = Precision::Legacy;
        let q12_eff = effective(&q12);
        let (q12_uncapped, q12_total, q12_pending) = run_eff(&q12_eff, &[(0.0, -120.0)], dt, 400);
        assert!(!q12_pending && q12_total == -144);
        for cap in [4000.0, 20000.0] {
            let mut eff = q12_eff.clone();
            eff.max_speed_px_s = Some(cap);
            let (rows, total, pending) = run_eff(&eff, &[(0.0, -120.0)], dt, 400);
            assert!(!pending && total == -144, "{name} q12 cap {cap}");
            assert_eq!(rows, q12_uncapped, "{name} q12 cap {cap} rows");
        }
        let mut capped_q12 = q12_eff.clone();
        capped_q12.max_speed_px_s = Some(600.0);
        let (rows, total, pending) = run_eff(&capped_q12, &[(0.0, -120.0)], dt, 400);
        assert!(!pending && total == -144, "{name} q12 cap 600");
        assert!(
            rows.last().unwrap().0 > q12_uncapped.last().unwrap().0 + 100.0,
            "{name} q12 cap 600 should stretch the tail: {rows:?}"
        );
    }
}

#[test]
fn sub_quantum_ring_batches_are_dropped_and_do_not_arm_coast_brake() {
    let dt = 1000.0 / 120.0;

    // q=12 tiny event: delta 1 at step 144 -> D=1.2, flush_magnitude == 0.
    // It must not leave a zero-output active segment/pending batch, and a
    // later real reversal must not be swallowed by the coast brake.
    let mut s = default_settings();
    s.coast_brake_on_reversal = true;
    let eff = effective(&s);
    assert_eq!(eff.quantum, 12);
    let mut engine = ScrollEngine::new();
    engine.on_wheel(Axis::Vertical, -1.0, 0.0, &eff, InputSource::HighResWheel);
    assert!(
        !engine.has_pending(),
        "q=12 tiny event opened a phantom batch"
    );
    let mut now = 0.0;
    let mut early = Vec::new();
    for _ in 0..30 {
        now += dt;
        for out in engine.step(dt, now) {
            early.push(out.delta);
        }
    }
    assert!(early.is_empty(), "phantom rows: {early:?}");
    assert!(!engine.has_pending());
    // Reversal after the 160 ms coast-brake gap must still be captured.
    engine.on_wheel(Axis::Vertical, 120.0, now, &eff, InputSource::Wheel);
    let mut reverse_rows = Vec::new();
    let mut now2 = now;
    for _ in 0..120 {
        now2 += dt;
        for out in engine.step(dt, now2) {
            reverse_rows.push(out.delta);
        }
        if !engine.has_pending() {
            break;
        }
    }
    assert!(!engine.has_pending());
    assert_eq!(
        reverse_rows.iter().sum::<i32>(),
        144,
        "coast brake dropped a real reversal after a phantom q12 batch: {reverse_rows:?}"
    );
    assert!(reverse_rows.iter().all(|&d| d > 0));

    // q=1 tiny event (Alt precision speed scale 0.35, D=0.42 -> target 0):
    // the actual old phantom-motion reproducer (220 ms of pending, coast
    // brake drops the reverse event completely).
    let mut s1 = default_settings();
    s1.animation_time_ms = 220.0;
    s1.acceleration_max = 1.0;
    s1.coast_brake_on_reversal = true;
    s1.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: false,
        adaptive: false,
        ..MotionOptions::default()
    };
    let mut eff1 = effective(&s1);
    eff1.speed_scale = 0.35;
    assert_eq!((eff1.engine_mode, eff1.quantum), (EngineMode::Legacy, 1));
    for easing in [EasingMode::QuinticOut, EasingMode::Pulse] {
        let mut cfg = eff1.clone();
        cfg.easing_mode = easing;
        let mut engine = ScrollEngine::new();
        engine.on_wheel(Axis::Vertical, -1.0, 0.0, &cfg, InputSource::HighResWheel);
        assert!(
            !engine.has_pending(),
            "{easing:?}: q=1 tiny phantom pending"
        );
        let mut now = 0.0;
        let mut early = Vec::new();
        for _ in 0..30 {
            now += dt;
            for out in engine.step(dt, now) {
                early.push(out.delta);
            }
        }
        assert!(early.is_empty(), "{easing:?}: phantom rows {early:?}");
        let mut reverse_cfg = cfg.clone();
        reverse_cfg.speed_scale = 1.0;
        engine.on_wheel(Axis::Vertical, 120.0, now, &reverse_cfg, InputSource::Wheel);
        let mut rows = Vec::new();
        for _ in 0..120 {
            now += dt;
            for out in engine.step(dt, now) {
                rows.push(out.delta);
            }
            if !engine.has_pending() {
                break;
            }
        }
        assert!(!engine.has_pending(), "{easing:?}: reverse pending");
        assert_eq!(
            rows.iter().sum::<i32>(),
            144,
            "{easing:?}: reverse after tiny q=1 batch must emit full target: {rows:?}"
        );
    }
}

#[test]
fn whole_notch_pending_clamp_rounds_before_limit_and_ignores_zero_notches() {
    // Cap 650 gives a ring pending limit of 650 * 32 = 20 800 units (not a
    // multiple of 120). 173 whole notches queue 20 760 units; the next event
    // (raw 144 -> one notch 120) does not fit in the remaining 40 units. The
    // old code clamped 144 -> 40 then rounded the remainder back up to 120,
    // overshooting the pending limit (20 880). Rounding before the clamp and
    // flooring the clamped distance to the notch grid drops the event.
    let dt = 1000.0 / 120.0;
    let mut s = stock_v4_physics_settings();
    s.acceleration_max = 1.0;
    s.max_speed_px_s = Some(650.0);
    s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    let eff = effective(&s);
    assert_eq!(eff.engine_mode, EngineMode::WholeNotch);
    assert_eq!(eff.quantum, 120);

    let mut engine = ScrollEngine::new();
    for _ in 0..173 {
        engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
    }
    let pending_before = engine.axes[0].final_target - engine.axes[0].emitted;
    assert_eq!(pending_before, -20_760);
    engine.on_wheel(Axis::Vertical, -120.0, 0.0, &eff, InputSource::Wheel);
    let pending_after = engine.axes[0].final_target - engine.axes[0].emitted;
    assert_eq!(
        pending_after, -20_760,
        "an event that floors to zero notches must be ignored"
    );
    assert!(pending_after.abs() <= 20_800, "pending limit overshoot");

    let mut now = 0.0;
    let mut total = 0i64;
    let mut rows = Vec::new();
    for _ in 0..6000 {
        now += dt;
        for out in engine.step(dt, now) {
            assert!(out.delta < 0 && out.delta % 120 == 0, "row {out:?}");
            total += out.delta as i64;
            rows.push(out.delta);
        }
        if !engine.has_pending() {
            break;
        }
    }
    assert!(!engine.has_pending(), "whole-notch drain pending");
    assert_eq!(total, -20_760, "clamped total must not overshoot limit");
    assert_eq!(rows.len(), 173, "exactly 173 whole notches");
}
