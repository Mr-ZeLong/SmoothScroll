//! Shared helpers for the golden-vector integration tests.
//!
//! The vectors were recorded against the original v1.41 WASM engine defaults
//! (`step=144`, `T=220`, `mv=20`, `am=10`, `tail=5`, `QuinticOut`, 12-unit
//! precision). The baseline is a frozen literal fixture
//! (`tests/fixtures/v1_41_baseline_settings.json`) so future changes to the
//! app's `AppSettings::default()` cannot perturb the oracle rows. Each
//! vector's partial settings are merged onto that frozen baseline.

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
    let mut base: Value =
        serde_json::from_str(include_str!("../fixtures/v1_41_baseline_settings.json"))
            .expect("frozen v1.41 baseline fixture");
    merge(&mut base, raw);
    serde_json::from_value(base).expect("settings parse")
}
