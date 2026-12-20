//! One-shot cleanup of persisted data that is no longer part of the app.
//!
//! `touchpad_acceleration_factor` has no consumer since 2.0.0 (settings keeps
//! unknown fields in `extra`, so it would otherwise linger until the next
//! normal save), and the scroll-statistics feature was removed entirely, so
//! the retired `stats.json` and `stats-reset.request` files are deleted. The
//! runtime calls this once at startup (never from `--ui-only` or a UI child);
//! genuinely unknown/future settings fields in `extra` are preserved.

use std::fs;

use super::paths::AppPaths;
use super::settings_io::{write_file_atomic, LoadedSettings};

/// Remove retired on-disk data. Returns true when anything was rewritten or
/// deleted. Skips settings writes while the file is write-locked (corrupt/newer
/// schema); the stats files are removed regardless.
pub fn drop_legacy_persisted_keys(paths: &AppPaths, loaded: &LoadedSettings) -> bool {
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
    for name in ["stats.json", "stats-reset.request"] {
        let path = paths.config_dir.join(name);
        if path.is_file() && fs::remove_file(&path).is_ok() {
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_settings;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("smoothscroll-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn legacy_keys_and_stats_files_are_removed_on_migration() {
        let dir = tmp_dir("legacy-migrate");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        fs::write(
            &paths.settings,
            r#"{"touchpad_acceleration_factor": 2.0, "some_future_field": 7}"#,
        )
        .unwrap();
        let stats_path = paths.config_dir.join("stats.json");
        let reset_path = paths.config_dir.join("stats-reset.request");
        fs::write(&stats_path, r#"{"date": "2026-12-19", "total_notches": 3}"#).unwrap();
        fs::write(&reset_path, "1797775000000").unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        assert!(drop_legacy_persisted_keys(&paths, &loaded));
        let settings_text = fs::read_to_string(&paths.settings).unwrap();
        assert!(
            !settings_text.contains("touchpad_acceleration_factor"),
            "{settings_text}"
        );
        assert!(
            settings_text.contains("some_future_field"),
            "{settings_text}"
        );
        assert!(!stats_path.exists(), "legacy stats.json should be removed");
        assert!(
            !reset_path.exists(),
            "legacy stats-reset.request should be removed"
        );
        // Second call is a no-op.
        assert!(!drop_legacy_persisted_keys(&paths, &loaded));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_stats_files_are_removed_even_when_settings_are_write_locked() {
        let dir = tmp_dir("legacy-locked");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        fs::write(&paths.settings, "{not json").unwrap();
        let started = fs::metadata(&paths.settings).unwrap().modified().unwrap();
        fs::write(paths.config_dir.join("stats.json"), "{}").unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        assert!(loaded.write_lock.is_some());
        assert!(drop_legacy_persisted_keys(&paths, &loaded));
        assert!(!paths.config_dir.join("stats.json").exists());
        assert_eq!(
            fs::metadata(&paths.settings).unwrap().modified().unwrap(),
            started,
            "write-locked settings must not be rewritten"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
