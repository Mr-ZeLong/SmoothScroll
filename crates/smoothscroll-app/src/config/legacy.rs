//! One-shot cleanup of persisted keys that were removed from the schema.
//!
//! `touchpad_acceleration_factor` (settings) and `profile_switches` (stats)
//! have no consumer since 2.0.0. Deserialization tolerates them (settings keeps
//! unknown fields in `extra`; stats ignores unknown fields), but the files only
//! lose them on their next normal save. The runtime calls this once at startup
//! (never from `--ui-only` or a UI child) so old configs are rewritten once,
//! while genuinely unknown/future fields in `extra` are preserved.

use std::fs;

use smoothscroll_core::stats::DailyStats;

use super::paths::AppPaths;
use super::settings_io::{write_file_atomic, LoadedSettings};
use super::stats::write_stats;

/// Rewrite `settings.json`/`stats.json` if they still contain removed legacy
/// keys. Returns true when at least one file was rewritten. Skips settings
/// writes while the file is write-locked (corrupt/newer schema) and is a no-op
/// when the keys are already gone.
pub fn drop_legacy_persisted_keys(
    paths: &AppPaths,
    loaded: &LoadedSettings,
    stats: &DailyStats,
) -> bool {
    let mut changed = false;
    if loaded.write_lock.is_none() {
        if let Ok(raw) = fs::read_to_string(&paths.settings) {
            if raw.contains("touchpad_acceleration_factor") {
                if let Ok(json) = serde_json::to_string_pretty(&loaded.settings) {
                    if write_file_atomic(&paths.settings, json.as_bytes()).is_ok() {
                        changed = true;
                    }
                }
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(&paths.stats) {
        if raw.contains("profile_switches") && write_stats(&paths.stats, stats).is_ok() {
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{load_settings, load_stats};
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("smoothscroll-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn legacy_persisted_keys_are_dropped_on_migration() {
        let dir = tmp_dir("legacy-migrate");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        fs::write(
            &paths.settings,
            r#"{"touchpad_acceleration_factor": 2.0, "some_future_field": 7}"#,
        )
        .unwrap();
        fs::write(
            &paths.stats,
            r#"{"date": "2026-12-19", "total_notches": 3, "profile_switches": 9}"#,
        )
        .unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        let stats = load_stats(&paths.stats, "2026-12-19");
        assert!(drop_legacy_persisted_keys(&paths, &loaded, &stats));
        let settings_text = fs::read_to_string(&paths.settings).unwrap();
        assert!(
            !settings_text.contains("touchpad_acceleration_factor"),
            "{settings_text}"
        );
        assert!(
            settings_text.contains("some_future_field"),
            "{settings_text}"
        );
        let stats_text = fs::read_to_string(&paths.stats).unwrap();
        assert!(!stats_text.contains("profile_switches"), "{stats_text}");
        assert!(stats_text.contains("\"total_notches\": 3"), "{stats_text}");
        // Second call is a no-op.
        assert!(!drop_legacy_persisted_keys(&paths, &loaded, &stats));
        let _ = fs::remove_dir_all(&dir);
    }
}
