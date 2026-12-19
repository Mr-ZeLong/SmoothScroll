//! Frame-exact comparison against the high-resolution input path (input
//! kind 1) of the real Engine V3 WASM. `research/engine/gen_highres_vectors.mjs`
//! produces the golden vectors from the patched wrapper (`SMOOTHSCROLL_HIGHRES=1`).
use serde_json::Value;
use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{Axis, EffectiveConfig, InputSource, RouteFlags};
use smoothscroll_core::settings::{Precision, WheelOutputMode};

mod support;

fn run_vector(v: &Value) -> (Vec<[i32; 2]>, [i32; 2]) {
    let settings_val = &v["settings"];
    let s = support::vector_settings(settings_val);
    let mut eff = EffectiveConfig::default_from(&s);
    eff.v3_active = s.v3_native_active();
    eff.quantum = if s.wheel_output_mode == WheelOutputMode::PreserveWholeNotches {
        120
    } else if s.motion_options.precision == Precision::Unit {
        1
    } else {
        12
    };
    if eff.screen_span_scale {
        if let Some(h) = v["monitor_height_px"].as_f64() {
            eff.screen_span_factor = (h / 1080.0).clamp(0.85, 1.35);
        }
    }
    let source = match v["source"].as_str() {
        Some("HighResWheel") => InputSource::HighResWheel,
        Some("Touchpad") => InputSource::Touchpad,
        _ => InputSource::Wheel,
    };
    let dt = v["dt"].as_f64().unwrap_or(1000.0 / 120.0);
    let max_ms = v["maxMs"].as_f64().unwrap_or(9000.0);
    let mut events: Vec<(f64, i32, Axis)> = v["events"]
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
            engine.on_wheel(axis, delta as f64, at, &eff, &RouteFlags::default(), source);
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
fn compare_highres_vectors() {
    let raw = include_str!("../../../research/engine/highres_vectors.json");
    let root: Value = serde_json::from_str(raw).expect("highres vectors json");
    let vectors = root["vectors"].as_array().unwrap();
    let verbose = std::env::var("VECTOR_VERBOSE").is_ok();
    let mut failed = 0usize;
    let mut totals_ok = 0usize;
    let mut rows_ok = 0usize;
    for v in vectors {
        let id = v["id"].as_str().unwrap();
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
        let (got_steps, got_total) = run_vector(v);
        let total_ok = got_total == exp_total;
        if total_ok {
            totals_ok += 1;
        }
        let rows_exact = got_steps == exp_steps;
        if rows_exact {
            rows_ok += 1;
        } else {
            failed += 1;
        }
        if verbose || !rows_exact || !total_ok {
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
        "HIGHRES SUMMARY totals {totals_ok}/{} rows exact {rows_ok}/{} (rows mismatched {failed})",
        vectors.len(),
        vectors.len()
    );
    assert_eq!(
        totals_ok,
        vectors.len(),
        "every high-res vector total must match"
    );
    assert_eq!(
        rows_ok,
        vectors.len(),
        "every high-res vector must match row-for-row"
    );
}
