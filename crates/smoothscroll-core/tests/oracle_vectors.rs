//! Compares `ScrollEngine` step-by-step against the 70 golden vectors
//! generated from the real v1.41 WASM engine (`research/engine/vectors.json`).
use serde_json::Value;
use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{Axis, EffectiveConfig, InputSource, RouteFlags};
use smoothscroll_core::settings::{AppSettings, EasingMode, Precision};

mod support;

fn run_vector(settings: &Value, events: &Value, dt: f64, max_ms: f64) -> (Vec<[i32; 2]>, [i32; 2]) {
    let s = support::vector_settings(settings);
    // Resolve the engine mode/output policy through the single resolver the
    // live routing path uses; tests no longer re-derive V3/quantum rules.
    let eff = EffectiveConfig::from_settings(&s);
    let mut events: Vec<(f64, i32, Axis)> = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let at = e["at"].as_f64().unwrap_or(0.0);
            let delta = e["delta"].as_i64().unwrap() as i32;
            let axis = if e["axis"].as_str() == Some("h") {
                Axis::Horizontal
            } else {
                Axis::Vertical
            };
            (at, delta, axis)
        })
        .collect();
    events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut engine = ScrollEngine::new();
    let mut steps: Vec<[i32; 2]> = Vec::new();
    let mut total = [0i32; 2];
    let n = (max_ms / dt).ceil() as usize;
    let mut ei = 0;
    for i in 1..=n {
        let now = i as f64 * dt;
        while ei < events.len() && events[ei].0 <= now + 1e-9 {
            let (at, delta, axis) = events[ei];
            let delta = if s.reverse_wheel_direction {
                -delta
            } else {
                delta
            };
            engine.on_wheel(
                axis,
                delta as f64,
                at,
                &eff,
                &RouteFlags::default(),
                InputSource::Wheel,
            );
            ei += 1;
        }
        let out = engine.step(dt, now);
        let mut y = 0;
        let mut x = 0;
        for o in out {
            match o.axis {
                Axis::Vertical => y += o.delta,
                Axis::Horizontal => x += o.delta,
            }
        }
        steps.push([y, x]);
        total[0] += y;
        total[1] += x;
        if ei == events.len() && !engine.has_pending() {
            break;
        }
    }
    (steps, total)
}

#[test]
fn compare_oracle_vectors() {
    let raw = include_str!("../../../research/engine/vectors.json");
    let root: Value = serde_json::from_str(raw).expect("vectors json");
    let vectors = root["vectors"].as_array().unwrap();
    let verbose = std::env::var("VECTOR_VERBOSE").is_ok();
    let mut failed = 0usize;
    let mut rows_ok = 0usize;
    let mut totals_ok = 0usize;
    for v in vectors {
        let id = v["id"].as_str().unwrap();
        let dt = v["dt"].as_f64().unwrap_or(1000.0 / 120.0);
        let max_ms = v["maxMs"].as_f64().unwrap_or(9000.0);
        let exp = &v["expected"];
        let exp_steps: Vec<[i32; 2]> = exp["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| [s[0].as_i64().unwrap() as i32, s[1].as_i64().unwrap() as i32])
            .collect();
        let exp_total = [
            exp["total"][0].as_i64().unwrap() as i32,
            exp["total"][1].as_i64().unwrap() as i32,
        ];
        let (got_steps, got_total) = run_vector(&v["settings"], &v["events"], dt, max_ms);
        let total_ok = got_total == exp_total;
        if total_ok {
            totals_ok += 1;
        }
        let rows_ok_here = got_steps == exp_steps;
        if rows_ok_here {
            rows_ok += 1;
        } else {
            failed += 1;
        }
        if verbose || !rows_ok_here || !total_ok {
            let diff = got_steps
                .iter()
                .zip(exp_steps.iter())
                .filter(|(a, b)| a != b)
                .count()
                + got_steps.len().abs_diff(exp_steps.len());
            println!(
                "{id}: total got {:?} exp {:?} {} | rows got {} exp {} diff {}",
                got_total,
                exp_total,
                if total_ok { "OK" } else { "MISMATCH" },
                got_steps.len(),
                exp_steps.len(),
                diff
            );
            if verbose {
                println!(
                    "  got: {:?}",
                    got_steps
                        .iter()
                        .flatten()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                );
                println!(
                    "  exp: {:?}",
                    exp_steps
                        .iter()
                        .flatten()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
        }
    }
    println!(
        "SUMMARY totals {totals_ok}/{} rows exact {rows_ok}/{} (rows mismatched {failed})",
        vectors.len(),
        vectors.len()
    );
    assert_eq!(
        totals_ok,
        vectors.len(),
        "every oracle vector total must match the measured Engine V3/WASM values"
    );
    // Every vector must now match row-for-row, not just in total. The list
    // below highlights the previously-hardest scenarios (Physics/Adaptive
    // retargeting, flick, cap drain and the legacy ring quantizer).
    let exact_ids = [
        // single detents
        "physics_single_unit",
        "physics_single_legacy12",
        "physics_single_cap1000_unit",
        "physics_single_minus60_unit",
        "adaptive_single_unit",
        "adaptive_single_legacy12",
        "adaptive_minus60_unit",
        // multi-event Physics (retargeted ramp -> exp -> linear)
        "physics_rolling_12x50_unit",
        "physics_flick_off_0_60_100_120",
        "physics_flick_on_0_60_100_120",
        "physics_flick_on_nonflick_0_60_100",
        "physics_highres_inert_rolling",
        "physics_reversal_gap100_unit",
        "physics_reversal_gap160_unit",
        "coast_physics_gap260_normal",
        // multi-event Adaptive (Pulse -> Physics hand-off)
        "adaptive_rolling_12x50_unit",
        "adaptive_3x50_unit",
        "adaptive_2x50_unit",
        "adaptive_flick_on_0_60_100_120",
        "physics_rolling_12x50_cap4000_unit",
        "legacy_rolling_12x50_unit",
        "legacy_rolling_12x50_cadence_unit",
        "legacy_rolling_3x50_unit",
        "legacy_delta_minus10_legacy12",
        "suspend_v3_forces_legacy",
    ];
    for v in vectors {
        let id = v["id"].as_str().unwrap();
        if exact_ids.contains(&id) {
            let exp_steps: Vec<[i32; 2]> = v["expected"]["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| [s[0].as_i64().unwrap() as i32, s[1].as_i64().unwrap() as i32])
                .collect();
            let dt = v["dt"].as_f64().unwrap_or(1000.0 / 120.0);
            let max_ms = v["maxMs"].as_f64().unwrap_or(9000.0);
            let (got, _) = run_vector(&v["settings"], &v["events"], dt, max_ms);
            assert_eq!(got, exp_steps, "{id} rows must match the oracle exactly");
        }
    }
    assert_eq!(
        rows_ok,
        vectors.len(),
        "every oracle vector must now match row-for-row"
    );
    assert_eq!(failed, 0, "row mismatches remain");
}

#[test]
fn frozen_v1_41_baseline_fixture_is_literal() {
    // The oracle baseline comes from `tests/fixtures/v1_41_baseline_settings.json`
    // (a frozen literal), not from the current app default: future default
    // changes must not perturb the golden rows.
    let s = support::vector_settings(&serde_json::json!({}));
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
            s.tail_to_head_ratio
        ),
        (144.0, 220.0, 20.0, 10.0, 5.0)
    );
    assert_eq!(s.easing_mode, EasingMode::QuinticOut);
    assert!(s.animation_easing);
    assert_eq!(s.motion_options.precision, Precision::Legacy);
    assert!(!s.motion_options.physics);
    assert!(!s.motion_options.adaptive);
    assert!(!s.motion_options.detent_cadence);
    assert!(!s.motion_options.flick_momentum);
    // The shipped app default intentionally differs from the v1.41 baseline.
    let app_default = AppSettings::default();
    assert_eq!(app_default.animation_time_ms, 260.0);
    assert_eq!(app_default.motion_options.precision, Precision::Unit);
}
