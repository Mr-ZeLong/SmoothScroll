//! One-shot cleanup of persisted data that is no longer part of the app.
//!
//! `touchpad_acceleration_factor` has no consumer since 2.0.0 (settings keeps
//! unknown fields in `extra`, so it would otherwise linger until the next
//! normal save), and the scroll-statistics feature was removed entirely, so
//! the retired `stats.json` and `stats-reset.request` files are deleted. The
//! runtime calls this once at startup (never from `--ui-only` or a UI child);
//! genuinely unknown/future settings fields in `extra` are preserved.

use std::fs;
use std::time::Duration;

use super::lock::SettingsLock;
use super::paths::AppPaths;
use super::settings_io::{fnv1a64, write_file_atomic, LoadedSettings};

/// What [`drop_legacy_persisted_keys`] actually did, so the runtime logs only
/// the actions that took place (never a generic "dropped key and stats files"
/// line when only one of them happened).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyCleanup {
    pub settings_rewritten: bool,
    pub removed_stats: Vec<&'static str>,
}

impl LegacyCleanup {
    /// True when anything was rewritten or deleted.
    pub fn changed(&self) -> bool {
        self.settings_rewritten || !self.removed_stats.is_empty()
    }

    /// Accurate one-line summary of the performed actions.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.settings_rewritten {
            parts.push(
                "dropped legacy touchpad_acceleration_factor key from settings.json".to_owned(),
            );
        }
        if !self.removed_stats.is_empty() {
            parts.push(format!(
                "removed retired stats files: {}",
                self.removed_stats.join(", ")
            ));
        }
        parts.join("; ")
    }
}

/// Remove retired on-disk data and report exactly what was done.
///
/// The legacy key is detected as a **top-level JSON key** on the parsed file
/// (not as a raw substring): a config that merely mentions
/// `touchpad_acceleration_factor` inside a string value or a nested unknown
/// object is not rewritten on every startup. Writes happen under the settings
/// lock; settings writes are skipped while the file is write-locked
/// (corrupt/newer schema) or when the file changed since it was loaded (audit
/// R-4: re-read and verify under the lock instead of overwriting a concurrent
/// save with the older `loaded.settings` snapshot), while retired stats files
/// are removed regardless.
pub fn drop_legacy_persisted_keys(paths: &AppPaths, loaded: &LoadedSettings) -> LegacyCleanup {
    // Serialize with the UI child's settings writer: this normally runs before
    // any child exists, but a closing child from a previous runtime could still
    // be saving. If the lock is busy, skip and retry on the next startup.
    let Some(_guard) = SettingsLock::acquire_timeout(&paths.config_dir, Duration::from_millis(500))
    else {
        return LegacyCleanup::default();
    };
    let mut cleanup = LegacyCleanup::default();
    if loaded.write_lock.is_none() {
        if let Ok(raw) = fs::read_to_string(&paths.settings) {
            let unchanged_since_load = loaded.signature == Some(fnv1a64(raw.as_bytes()));
            if !unchanged_since_load {
                // A concurrent writer (e.g. a closing UI child from a previous
                // runtime, a second runtime or an external editor) replaced
                // settings.json after `loaded` was read. Never rewrite it from
                // the older snapshot; the next startup/load retries cleanup.
                paths.log(
                    "legacy cleanup: settings.json changed since load; skipping rewrite (stale snapshot not written)",
                );
            } else {
                let has_legacy_key = serde_json::from_str::<serde_json::Value>(&raw)
                    .ok()
                    .is_some_and(|value| value.get("touchpad_acceleration_factor").is_some());
                if has_legacy_key {
                    match serde_json::to_string_pretty(&loaded.settings) {
                        Ok(json) => match write_file_atomic(&paths.settings, json.as_bytes()) {
                            Ok(()) => cleanup.settings_rewritten = true,
                            Err(err) => paths.log(&format!(
                                "legacy cleanup: could not rewrite settings.json: {err}"
                            )),
                        },
                        Err(err) => paths.log(&format!(
                            "legacy cleanup: could not serialize settings.json: {err}"
                        )),
                    }
                }
            }
        }
    }
    for name in ["stats.json", "stats-reset.request"] {
        let path = paths.config_dir.join(name);
        if path.is_file() && fs::remove_file(&path).is_ok() {
            cleanup.removed_stats.push(name);
        }
    }
    cleanup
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
            // Current style marker so `load_settings` does not run the
            // one-time default-style migration write: this test isolates the
            // legacy top-level key cleanup.
            r#"{"settings_schema_version": 3, "style_default_version": 5, "touchpad_acceleration_factor": 2.0, "some_future_field": 7}"#,
        )
        .unwrap();
        let stats_path = paths.config_dir.join("stats.json");
        let reset_path = paths.config_dir.join("stats-reset.request");
        fs::write(&stats_path, r#"{"date": "2026-12-19", "total_notches": 3}"#).unwrap();
        fs::write(&reset_path, "1797775000000").unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(cleanup.settings_rewritten);
        assert_eq!(
            cleanup.removed_stats,
            vec!["stats.json", "stats-reset.request"]
        );
        assert!(cleanup.changed());
        assert_eq!(
            cleanup.summary(),
            "dropped legacy touchpad_acceleration_factor key from settings.json; removed retired stats files: stats.json, stats-reset.request"
        );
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
        let second = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(!second.changed());
        assert!(second.summary().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// R-4: the cleanup re-reads the file under the settings lock and only
    /// rewrites when it is still byte-identical to the snapshot `loaded` was
    /// parsed from. A concurrent save (e.g. an old closing UI child, a second
    /// runtime or an external editor) must never be overwritten by the older
    /// `loaded.settings` snapshot.
    #[test]
    fn stale_loaded_snapshot_does_not_overwrite_a_concurrent_save() {
        let dir = tmp_dir("legacy-stale-snapshot");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        let original = r#"{"settings_schema_version": 3, "style_default_version": 5, "touchpad_acceleration_factor": 2.0, "step_size_px": 100.0}"#;
        fs::write(&paths.settings, original).unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        assert!(loaded.signature.is_some(), "load records the read bytes");

        // A concurrent writer saves a newer file (still carrying the legacy
        // key) after `loaded` was parsed.
        let newer = r#"{"settings_schema_version": 3, "style_default_version": 5, "touchpad_acceleration_factor": 2.0, "step_size_px": 321.0}"#;
        fs::write(&paths.settings, newer).unwrap();
        let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(
            !cleanup.settings_rewritten,
            "the stale snapshot must not be written over the concurrent save"
        );
        assert_eq!(
            fs::read_to_string(&paths.settings).unwrap(),
            newer,
            "the concurrent save must survive byte-for-byte"
        );

        // Without a concurrent change, a fresh load+cleanup still drops the
        // legacy key and preserves the newer value.
        let loaded = load_settings(&paths.settings, &paths);
        let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(cleanup.settings_rewritten);
        let text = fs::read_to_string(&paths.settings).unwrap();
        assert!(
            !text.contains("touchpad_acceleration_factor"),
            "legacy key should be dropped: {text}"
        );
        assert!(text.contains("321"), "newer value preserved: {text}");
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
        let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(!cleanup.settings_rewritten);
        assert_eq!(cleanup.removed_stats, vec!["stats.json"]);
        assert!(cleanup.changed());
        assert!(!paths.config_dir.join("stats.json").exists());
        assert_eq!(
            fs::metadata(&paths.settings).unwrap().modified().unwrap(),
            started,
            "write-locked settings must not be rewritten"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_key_inside_string_or_nested_object_does_not_trigger_rewrite() {
        // R17: the token appearing in any string value (e.g. a profile name or
        // `dismissed_announcement_id`) or inside a nested unknown object must
        // not rewrite settings.json on every startup; only a top-level key is
        // legacy data to drop.
        let dir = tmp_dir("legacy-substring");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        let original = r#"{
  "settings_schema_version": 3,
  "style_default_version": 5,
  "dismissed_announcement_id": "touchpad_acceleration_factor",
  "some_future_field": {"touchpad_acceleration_factor": 2.0},
  "step_size_px": 150.0
}"#;
        fs::write(&paths.settings, original).unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        assert!(loaded.write_lock.is_none());
        let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
        assert!(
            !cleanup.changed(),
            "nothing legacy at top level: {cleanup:?}"
        );
        assert_eq!(
            fs::read_to_string(&paths.settings).unwrap(),
            original,
            "settings.json must stay byte-identical when no top-level legacy key exists"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_cleanup_summary_reports_only_the_action_that_happened() {
        let only_settings = LegacyCleanup {
            settings_rewritten: true,
            removed_stats: Vec::new(),
        };
        assert_eq!(
            only_settings.summary(),
            "dropped legacy touchpad_acceleration_factor key from settings.json"
        );
        let only_stats = LegacyCleanup {
            settings_rewritten: false,
            removed_stats: vec!["stats-reset.request"],
        };
        assert_eq!(
            only_stats.summary(),
            "removed retired stats files: stats-reset.request"
        );
        assert!(!LegacyCleanup::default().changed());
    }
}
