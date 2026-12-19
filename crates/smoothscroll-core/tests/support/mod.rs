//! Shared helpers for the golden-vector integration tests.
//!
//! The vectors were recorded against the original v1.41 WASM engine defaults
//! (`step=144`, `T=220`, `mv=20`, `am=10`, `tail=5`, `QuinticOut`, 12-unit
//! precision). The app's `AppSettings::default()` is now its single tuned
//! feel, so the vector tests overlay each vector's partial settings onto the
//! engine defaults instead of onto the app default.

use serde_json::Value;
use smoothscroll_core::settings::AppSettings;

fn merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, value) in patch_map {
                match base_map.get_mut(key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

pub fn vector_settings(raw: &Value) -> AppSettings {
    let mut base = serde_json::to_value(AppSettings::default()).expect("default settings");
    base["step_size_px"] = 144.0.into();
    base["animation_time_ms"] = 220.0.into();
    base["max_velocity"] = 20.0.into();
    base["acceleration_max"] = 10.0.into();
    base["tail_to_head_ratio"] = 5.0.into();
    base["easing_mode"] = "QuinticOut".into();
    base["animation_easing"] = true.into();
    // Reset every V3 option: the app default now enables Physics, while the
    // golden vectors were recorded against the original Legacy defaults.
    base["motion_options"] = serde_json::json!({
        "precision": "legacy",
        "cancel_on_reversal": false,
        "detent_cadence": false,
        "physics": false,
        "adaptive": false,
        "flick_momentum": false,
    });
    merge(&mut base, raw);
    serde_json::from_value(base).expect("settings parse")
}
