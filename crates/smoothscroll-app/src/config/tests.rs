//! Unit tests for the config modules (same coverage as the former inline
//! `config.rs` test module, using the root's re-exports).

use super::*;

use super::logging::{
    AsyncLogger, LOG_BATCH_MAX_BYTES, LOG_FLUSH_INTERVAL, LOG_FLUSH_TIMEOUT, LOG_QUEUE_MAX_LINES,
};
use smoothscroll_core::settings::AppSettings;
use smoothscroll_core::stats::DailyStats;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("smoothscroll-test-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn missing_file_yields_defaults() {
    let dir = tmp_dir("missing");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let loaded = load_settings(&paths.settings, &paths);
    assert!(!loaded.loaded_from_disk);
    assert!(loaded.write_lock.is_none());
    assert!(loaded.settings.enabled);
}

#[test]
fn save_load_roundtrip_and_corrupt_backup() {
    let dir = tmp_dir("roundtrip");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let mut settings = AppSettings::default();
    settings.step_size_px = 150.0;
    settings.easing_mode = smoothscroll_core::settings::EasingMode::Pulse;
    save_settings(&paths.settings, &settings).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    assert!(loaded.loaded_from_disk);
    assert_eq!(loaded.settings.step_size_px, 150.0);
    assert!(loaded.write_lock.is_none());

    fs::write(&paths.settings, "{ not valid json").unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let lock = loaded.write_lock.expect("corrupt lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(lock.backup.as_ref().is_some_and(|p| p.exists()));
}

#[test]
fn newer_schema_locks_writes() {
    let dir = tmp_dir("newer");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    fs::write(
        &paths.settings,
        r#"{"settings_schema_version": 99, "step_size_px": 144, "future_field": {"a": 1}}"#,
    )
    .unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    assert_eq!(loaded.write_lock.unwrap().kind, WriteLockKind::NewerSchema);
    assert_eq!(loaded.settings.extra.get("future_field").unwrap()["a"], 1);
}

#[test]
fn import_accepts_raw_or_wrapped() {
    let dir = tmp_dir("import");
    let raw = dir.join("raw.json");
    fs::write(&raw, r#"{"step_size_px": 111}"#).unwrap();
    assert_eq!(parse_imported_settings(&raw).unwrap().step_size_px, 111.0);
    let wrapped = dir.join("wrapped.json");
    fs::write(&wrapped, r#"{"settings": {"step_size_px": 222}}"#).unwrap();
    assert_eq!(
        parse_imported_settings(&wrapped).unwrap().step_size_px,
        222.0
    );
    let bad = dir.join("bad.json");
    fs::write(&bad, r#"{"hello": 1}"#).unwrap();
    assert!(parse_imported_settings(&bad).is_err());
}

#[test]
fn fresh_install_uses_the_single_builtin_style() {
    let dir = tmp_dir("fresh-style");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert!(!loaded.loaded_from_disk);
    assert_eq!(s.style_default_version, 4);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (144.0, 260.0, 20.0, 4.0)
    );
    assert_eq!(
        s.easing_mode,
        smoothscroll_core::settings::EasingMode::QuinticOut
    );
    assert_eq!(
        s.motion_options.precision,
        smoothscroll_core::settings::Precision::Unit
    );
    assert!(s.motion_options.physics);
    assert_eq!(
        s.motion_mode(),
        smoothscroll_core::settings::MotionMode::Physics
    );
    assert!(s.horizontal_smoothness);
    assert!(s.compositor_pacing);
    assert!(s.app_profiles.is_empty());
}

#[test]
fn old_preset_config_migrates_to_default_style_and_persists() {
    let dir = tmp_dir("migrate-preset");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    // A migrated v1.41 config that still carried the removed Mac-like
    // preset values (100/500/15/6) plus user preferences.
    let old = r#"{
      "settings_schema_version": 3,
      "step_size_px": 100,
      "animation_time_ms": 500,
      "max_velocity": 15,
      "acceleration_max": 6,
      "easing_mode": "Pulse",
      "motion_options": {"precision": "unit"},
      "horizontal_smoothness": false,
      "compositor_pacing": false,
      "shift_wheel_behavior": "ConvertToHorizontal",
      "onboarding_completed_at": 123,
      "excluded_apps": ["foo.exe"]
    }"#;
    fs::write(&paths.settings, old).unwrap();

    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert_eq!(s.style_default_version, 4);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (144.0, 260.0, 20.0, 4.0)
    );
    assert_eq!(
        s.easing_mode,
        smoothscroll_core::settings::EasingMode::QuinticOut
    );
    assert_eq!(
        s.motion_options.precision,
        smoothscroll_core::settings::Precision::Unit
    );
    assert!(s.motion_options.physics);
    assert!(s.horizontal_smoothness);
    assert!(s.compositor_pacing);
    assert!(!s.suspend_v3_motion);
    // User preferences are retained.
    assert_eq!(
        s.shift_wheel_behavior,
        smoothscroll_core::settings::ShiftWheelBehavior::ConvertToHorizontal
    );
    assert_eq!(s.onboarding_completed_at, Some(123));
    assert_eq!(s.excluded_apps, vec!["foo.exe".to_owned()]);
    assert!(s.app_profiles.is_empty());

    // The migrated config was written back (so runtime and UI agree even
    // if the user never opens settings).
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 4);
    assert_eq!(on_disk["animation_time_ms"], 260.0);
    assert_eq!(on_disk["step_size_px"], 144.0);
    assert_eq!(on_disk["motion_options"]["physics"], true);
    assert_eq!(on_disk["shift_wheel_behavior"], "ConvertToHorizontal");
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("old preset 'mac_like'"));

    // Loading again is a no-op (migration runs once).
    let again = load_settings(&paths.settings, &paths);
    assert_eq!(again.settings, loaded.settings);
}

#[test]
fn custom_style_config_is_not_overwritten_by_migration() {
    let dir = tmp_dir("migrate-custom");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    let custom = r#"{
      "settings_schema_version": 3,
      "step_size_px": 111,
      "animation_time_ms": 333,
      "max_velocity": 7,
      "acceleration_max": 3,
      "easing_mode": "ExponentialOut",
      "motion_options": {"precision": "unit"},
      "horizontal_smoothness": false,
      "compositor_pacing": false
    }"#;
    fs::write(&paths.settings, custom).unwrap();

    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert_eq!(s.style_default_version, 4);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (111.0, 333.0, 7.0, 3.0)
    );
    assert_eq!(
        s.easing_mode,
        smoothscroll_core::settings::EasingMode::ExponentialOut
    );
    assert!(!s.horizontal_smoothness);
    assert!(!s.compositor_pacing);
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 4);
    assert_eq!(on_disk["step_size_px"], 111.0);
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("custom style kept"));
}

#[test]
fn importing_an_old_preset_backup_migrates_the_style() {
    let dir = tmp_dir("import-migrate");
    fs::create_dir_all(&dir).unwrap();
    let raw = dir.join("old-preset.json");
    fs::write(
        &raw,
        r#"{"settings_schema_version": 3, "step_size_px": 200, "animation_time_ms": 200, "max_velocity": 40, "acceleration_max": 14, "easing_mode": "Pulse"}"#,
    )
    .unwrap();
    let imported = parse_imported_settings(&raw).unwrap();
    assert_eq!(imported.style_default_version, 4);
    assert_eq!(
        (imported.step_size_px, imported.animation_time_ms),
        (144.0, 260.0)
    );
    assert_eq!(
        imported.easing_mode,
        smoothscroll_core::settings::EasingMode::QuinticOut
    );
    assert!(imported.motion_options.physics);
}

#[test]
fn v1_legacy_default_migrates_to_physics_default() {
    let dir = tmp_dir("migrate-v1");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    // Config written by the first preset-free build (144/190/20/8, Fine,
    // QuinticOut), with the user having tried Physics/flick/cadence in
    // Advanced. Still the v1 tuning, so it must upgrade.
    let v1 = r#"{
      "settings_schema_version": 3,
      "style_default_version": 1,
      "step_size_px": 144,
      "animation_time_ms": 190,
      "max_velocity": 20,
      "acceleration_max": 8,
      "easing_mode": "QuinticOut",
      "motion_options": {"precision": "unit", "physics": true, "adaptive": false, "cancel_on_reversal": true, "detent_cadence": true, "flick_momentum": true},
      "horizontal_smoothness": true,
      "compositor_pacing": true
    }"#;
    fs::write(&paths.settings, v1).unwrap();

    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert_eq!(s.style_default_version, 4);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (144.0, 260.0, 20.0, 4.0)
    );
    assert!(s.motion_options.physics);
    assert_eq!(
        s.motion_options.precision,
        smoothscroll_core::settings::Precision::Unit
    );
    assert!(!s.motion_options.flick_momentum);
    assert!(!s.motion_options.detent_cadence);
    assert_eq!(
        s.motion_mode(),
        smoothscroll_core::settings::MotionMode::Physics
    );
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 4);
    assert_eq!(on_disk["animation_time_ms"], 260.0);
    assert_eq!(on_disk["motion_options"]["physics"], true);
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("v1 Legacy default -> Physics"));
}

#[test]
fn custom_v1_style_is_not_overwritten() {
    let dir = tmp_dir("migrate-v1-custom");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    let v1 = r#"{
      "settings_schema_version": 3,
      "style_default_version": 1,
      "step_size_px": 144,
      "animation_time_ms": 230,
      "max_velocity": 20,
      "acceleration_max": 8,
      "easing_mode": "QuinticOut",
      "motion_options": {"precision": "unit", "physics": false, "adaptive": false}
    }"#;
    fs::write(&paths.settings, v1).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert_eq!(s.style_default_version, 4);
    assert_eq!(s.animation_time_ms, 230.0);
    assert_eq!(s.acceleration_max, 8.0);
    assert!(!s.motion_options.physics);
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("custom style kept"));
}

#[test]
fn v3_wechat_passthrough_is_removed_and_physics_is_kept() {
    let dir = tmp_dir("migrate-v2");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    // Config written by the short-lived v3 default: Physics feel plus a
    // default weixin -> Disabled pass-through binding.
    let v3 = r#"{
      "settings_schema_version": 3,
      "style_default_version": 3,
      "step_size_px": 144,
      "animation_time_ms": 260,
      "max_velocity": 20,
      "acceleration_max": 4,
      "easing_mode": "QuinticOut",
      "motion_options": {"precision": "unit", "physics": true},
      "horizontal_smoothness": true,
      "compositor_pacing": true,
      "app_profiles": {"weixin": "__disabled__"}
    }"#;
    fs::write(&paths.settings, v3).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
    assert_eq!(s.style_default_version, 4);
    // Feel stays Physics 144/260/20/4.
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (144.0, 260.0, 20.0, 4.0)
    );
    assert!(s.motion_options.physics);
    // The default pass-through binding is removed; WeChat is back on Physics.
    assert!(s.app_profile_entry("weixin").is_none());
    assert!(s.app_profiles.is_empty());
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 4);
    assert_eq!(on_disk["app_profiles"], serde_json::json!({}));
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("removed WeChat pass-through"));
}

#[test]
fn import_rejects_newer_schema_and_accepts_current() {
    let dir = tmp_dir("import-newer");
    let newer = dir.join("newer.json");
    fs::write(
        &newer,
        r#"{"settings_schema_version": 99, "step_size_px": 144}"#,
    )
    .unwrap();
    let err = parse_imported_settings(&newer).unwrap_err();
    assert!(
        err.contains("newer than supported"),
        "unexpected error: {err}"
    );
    let wrapped = dir.join("wrapped-newer.json");
    fs::write(
        &wrapped,
        r#"{"settings": {"settings_schema_version": 99, "step_size_px": 144}}"#,
    )
    .unwrap();
    assert!(parse_imported_settings(&wrapped).is_err());
    let current = dir.join("current.json");
    fs::write(
        &current,
        r#"{"settings_schema_version": 3, "step_size_px": 150}"#,
    )
    .unwrap();
    assert_eq!(
        parse_imported_settings(&current).unwrap().step_size_px,
        150.0
    );
}

#[test]
fn save_settings_is_atomic_and_leaves_no_tmp_files() {
    let dir = tmp_dir("atomic-save");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let mut settings = AppSettings::default();
    save_settings(&paths.settings, &settings).unwrap();
    settings.step_size_px = 160.0;
    save_settings(&paths.settings, &settings).unwrap();
    let names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(names.iter().any(|n| n == "settings.json"));
    assert!(
        !names.iter().any(|n| n.contains(".tmp-")),
        "stale temp files: {names:?}"
    );
    let loaded = load_settings(&paths.settings, &paths);
    assert_eq!(loaded.settings.step_size_px, 160.0);
}

#[test]
fn failed_atomic_write_never_deletes_destination() {
    let dir = tmp_dir("atomic-fail");
    let target = dir.join("settings.json");
    // A non-empty directory at the destination makes the rename fail.
    fs::create_dir_all(target.join("keep")).unwrap();
    let marker = target.join("keep").join("marker");
    fs::write(&marker, "keep").unwrap();
    assert!(write_file_atomic(&target, b"{}").is_err());
    assert!(
        marker.exists(),
        "destination contents were removed on failed save"
    );
    let names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|n| n.contains(".tmp-")),
        "stale temp files: {names:?}"
    );
}

#[test]
fn log_rotation_keeps_bounded_generations() {
    let dir = tmp_dir("log-rotate");
    let log = dir.join("smoothscroll.log");
    let line = "0123456789\n";
    let max_bytes = 25u64;
    for _ in 0..4 {
        append_log_line_rotating(&log, line, max_bytes, 3).unwrap();
    }
    assert!(dir.join("smoothscroll.log.1").exists());
    assert_eq!(fs::read_to_string(&log).unwrap(), line);
    for _ in 0..20 {
        append_log_line_rotating(&log, line, max_bytes, 3).unwrap();
    }
    assert!(dir.join("smoothscroll.log.3").exists());
    assert!(!dir.join("smoothscroll.log.4").exists());
    for i in 1..=3 {
        let len = fs::metadata(dir.join(format!("smoothscroll.log.{i}")))
            .unwrap()
            .len();
        assert!(
            len <= max_bytes + line.len() as u64,
            "generation {i} too large: {len}"
        );
    }
}

#[test]
fn live_export_guard_and_custom_dir_detection() {
    let dir = tmp_dir("guards");
    let other = tmp_dir("guards-other");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    assert!(is_live_config_target(&paths.settings, &dir));
    assert!(is_live_config_target(&paths.stats, &dir));
    assert!(is_live_config_target(&dir.join("settings.lock"), &dir));
    assert!(is_live_config_target(&dir.join("settings.json"), &dir));
    assert!(is_live_config_target(
        &dir.join("backups").join("..").join("settings.json"),
        &dir
    ));
    assert!(!is_live_config_target(
        &dir.join("backups").join("settings.json"),
        &dir
    ));
    assert!(!is_live_config_target(&dir.join("backup.json"), &dir));
    assert!(!is_live_config_target(&other.join("settings.json"), &dir));
    assert!(is_custom_config_dir(&dir));
    assert!(!is_custom_config_dir(&default_config_dir()));
    assert!(same_directory(&dir, &dir.join(".")));
    assert!(same_directory(
        &dir,
        &PathBuf::from(format!("{}/", dir.to_string_lossy()))
    ));
}

#[test]
fn poll_load_skips_missing_and_transient_but_reports_corrupt() {
    let dir = tmp_dir("poll-load");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    assert!(load_settings_for_poll(&paths.settings, &paths).is_none());
    save_settings(&paths.settings, &AppSettings::default()).unwrap();
    let loaded = load_settings_for_poll(&paths.settings, &paths).expect("poll load");
    assert!(loaded.loaded_from_disk);
    assert!(loaded.write_lock.is_none());

    let corrupt_backups = || -> Vec<String> {
        fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("settings.corrupt-"))
            .collect()
    };

    // First sighting of an unparsable file may be a half-written save or
    // editor rewrite: return None without sleeping or creating a backup.
    fs::write(&paths.settings, "{ not valid json").unwrap();
    assert!(load_settings_for_poll(&paths.settings, &paths).is_none());
    assert!(
        corrupt_backups().is_empty(),
        "first bad poll tick must not create a corrupt backup"
    );
    // The same unchanged file on a later tick is confirmed corrupt: one
    // backup + corrupt write-lock are produced and recovery is re-armed.
    let corrupt = load_settings_for_poll(&paths.settings, &paths).expect("corrupt poll");
    let lock = corrupt.write_lock.expect("corrupt lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(lock.backup.as_ref().is_some_and(|p| p.exists()));

    // Non-UTF8 payloads follow the same two-tick rule.
    fs::write(&paths.settings, [0xff, 0xfe, 0x00, 0x80]).unwrap();
    assert!(load_settings_for_poll(&paths.settings, &paths).is_none());
    let binary = load_settings_for_poll(&paths.settings, &paths).expect("non-utf8 poll");
    let lock = binary.write_lock.expect("non-utf8 corrupt lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(lock.backup.as_ref().is_some_and(|p| p.exists()));

    // A half-written file that completes before the next tick never
    // creates a backup or latches a write-lock.
    fs::write(&paths.settings, r#"{"step_size_px": 1"#).unwrap();
    assert!(load_settings_for_poll(&paths.settings, &paths).is_none());
    fs::write(&paths.settings, r#"{"step_size_px": 133}"#).unwrap();
    let recovered = load_settings_for_poll(&paths.settings, &paths).expect("recovered poll");
    assert!(recovered.write_lock.is_none());
    assert_eq!(recovered.settings.step_size_px, 133.0);
}

#[test]
fn save_retry_backoff_is_bounded() {
    use std::time::Duration;
    assert_eq!(save_retry_backoff(1), Duration::from_millis(500));
    assert_eq!(save_retry_backoff(2), Duration::from_millis(1000));
    assert_eq!(save_retry_backoff(3), Duration::from_millis(2000));
    assert_eq!(save_retry_backoff(4), Duration::from_millis(4000));
    assert_eq!(save_retry_backoff(5), Duration::from_millis(8000));
    assert_eq!(save_retry_backoff(50), Duration::from_millis(8000));
}

#[test]
fn merge_preserves_runtime_toggle_and_ui_edit() {
    // UI changed step while runtime flipped `enabled` on disk: both kept.
    let base = AppSettings::default();
    let mut edited = base.clone();
    edited.step_size_px = 160.0;
    let mut latest = base.clone();
    latest.enabled = !base.enabled;
    let merged = merge_settings_diff(&base, &edited, &latest);
    assert_eq!(merged.enabled, latest.enabled);
    assert_eq!(merged.step_size_px, 160.0);

    // Runtime toggle on disk + UI edit to unrelated field: both kept.
    let mut edited2 = base.clone();
    edited2.step_size_px = 200.0;
    let mut disk = base.clone();
    disk.enabled = !base.enabled;
    let merged2 = merge_settings_diff(&base, &edited2, &disk);
    assert_eq!(merged2.enabled, !base.enabled);
    assert_eq!(merged2.step_size_px, 200.0);
}

#[test]
fn merge_preserves_nested_unknown_and_latest_only_fields() {
    use serde_json::json;
    let mut base = AppSettings::default();
    base.extra.insert("future".into(), json!({"a": 1, "b": 2}));
    let mut edited = base.clone();
    edited.motion_options.physics = !base.motion_options.physics;
    edited.excluded_apps.push("foo.exe".into());
    edited.extra.insert("ui_added".into(), json!(7));
    let mut latest = base.clone();
    latest.enabled = !base.enabled;
    latest.hotkey_accelerator = "Ctrl+Alt+X".into();
    latest
        .extra
        .insert("future".into(), json!({"a": 1, "b": 9}));
    latest.extra.insert("only_latest".into(), json!(true));
    let merged = merge_settings_diff(&base, &edited, &latest);
    assert_eq!(merged.enabled, latest.enabled);
    assert_eq!(merged.hotkey_accelerator, "Ctrl+Alt+X");
    assert_eq!(merged.motion_options.physics, edited.motion_options.physics);
    assert_eq!(merged.excluded_apps, vec!["foo.exe".to_owned()]);
    assert_eq!(merged.extra.get("future").unwrap()["b"], 9);
    assert_eq!(merged.extra.get("only_latest"), Some(&json!(true)));
    assert_eq!(merged.extra.get("ui_added"), Some(&json!(7)));
}

#[test]
fn merge_map_edits_and_unchanged_edited() {
    let base = AppSettings::default();
    // Unchanged edit (base == edited) keeps the latest disk state as-is.
    let mut latest = base.clone();
    latest.step_size_px = 123.0;
    latest.enabled = !base.enabled;
    assert_eq!(merge_settings_diff(&base, &base, &latest), latest);

    // UI removed map key "b"; latest-only key "c" survives.
    let disabled = smoothscroll_core::settings::PROFILE_DISABLED.to_owned();
    let mut b = base.clone();
    b.app_profiles.insert("a".into(), disabled.clone());
    b.app_profiles.insert("b".into(), disabled.clone());
    let mut e = b.clone();
    e.app_profiles.remove("b");
    let mut l = b.clone();
    l.app_profiles.insert("c".into(), disabled.clone());
    l.enabled = !b.enabled;
    let merged = merge_settings_diff(&b, &e, &l);
    assert_eq!(merged.enabled, l.enabled);
    assert_eq!(
        merged.app_profiles.get("a").map(String::as_str),
        Some(disabled.as_str())
    );
    assert!(merged.app_profiles.get("b").is_none());
    assert_eq!(
        merged.app_profiles.get("c").map(String::as_str),
        Some(disabled.as_str())
    );
}

#[test]
fn update_settings_merges_under_lock_and_respects_write_lock() {
    let dir = tmp_dir("update-merge");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let base = AppSettings::default();

    // 1) Runtime overlay (enabled) preserves a UI edit already on disk.
    let mut ui = base.clone();
    ui.step_size_px = 160.0;
    save_settings(&paths.settings, &ui).unwrap();
    let saved = match update_settings(&paths, &base, |s| s.enabled = !base.enabled).unwrap() {
        SettingsSaveOutcome::Saved { settings, .. } => settings,
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected saved"),
    };
    assert_eq!(saved.enabled, !base.enabled);
    assert_eq!(saved.step_size_px, 160.0);

    // 2) UI diff-merge keeps the runtime's enabled change on disk and
    // applies the UI's step edit.
    let mut edited = base.clone();
    edited.step_size_px = 200.0;
    let saved = match update_settings(&paths, &base, |s| {
        *s = merge_settings_diff(&base, &edited, s)
    })
    .unwrap()
    {
        SettingsSaveOutcome::Saved { settings, .. } => settings,
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected saved"),
    };
    assert_eq!(saved.enabled, !base.enabled);
    assert_eq!(saved.step_size_px, 200.0);

    // 3) Missing file (fresh install) is created from fallback + update.
    fs::remove_file(&paths.settings).unwrap();
    let saved = match update_settings(&paths, &edited, |s| s.language = "zh".into()).unwrap() {
        SettingsSaveOutcome::Saved { settings, .. } => settings,
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected saved"),
    };
    assert_eq!(saved.language, "zh");
    assert_eq!(saved.step_size_px, 200.0);
    let on_disk = load_settings(&paths.settings, &paths);
    assert_eq!(on_disk.settings.language, "zh");

    // 4) Newer-schema file is write-locked: update returns WriteLocked and
    // leaves the disk file untouched.
    let locked_text = r#"{"settings_schema_version": 99, "step_size_px": 120}"#;
    fs::write(&paths.settings, locked_text).unwrap();
    let outcome = update_settings(&paths, &edited, |s| s.enabled = false).unwrap();
    assert!(matches!(outcome, SettingsSaveOutcome::WriteLocked { .. }));
    assert_eq!(fs::read_to_string(&paths.settings).unwrap(), locked_text);
}

#[test]
fn runtime_cookie_roundtrip_and_lock_name() {
    let dir = tmp_dir("cookie-lock");
    let other = tmp_dir("cookie-lock-other");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    assert!(read_runtime_cookie(&paths).is_none());
    let cookie = generate_runtime_cookie();
    assert_ne!(cookie, 0);
    assert_ne!(cookie, generate_runtime_cookie());
    write_runtime_cookie(&paths, cookie).unwrap();
    assert_eq!(read_runtime_cookie(&paths), Some(cookie));
    assert!(is_live_config_target(&paths.runtime_cookie, &dir));
    remove_runtime_cookie(&paths);
    assert!(read_runtime_cookie(&paths).is_none());
    assert_eq!(settings_lock_name(&dir), settings_lock_name(&dir));
    assert_ne!(settings_lock_name(&dir), settings_lock_name(&other));
    assert!(SettingsLock::acquire(&dir).is_some());
}

#[test]
fn wake_event_names_are_stable_distinct_and_config_keyed() {
    let dir = tmp_dir("wake-names");
    let other = tmp_dir("wake-names-other");
    let main = main_wake_event_name(&dir);
    let ui = ui_wake_event_name(&dir);
    // Session-local names using the same deterministic config-dir hash as
    // the settings mutex / tray instance key.
    assert!(main.starts_with("Local\\SmoothScrollMainWake_"), "{main}");
    assert!(ui.starts_with("Local\\SmoothScrollUiWake_"), "{ui}");
    assert_ne!(main, ui, "main and UI wake events must be separate");
    assert_eq!(main, main_wake_event_name(&dir));
    assert_eq!(ui, ui_wake_event_name(&dir));
    // Same config dir with different spelling/casing/relative parts maps to
    // the same names; a different config dir never shares them.
    let alt = dir.join(".").join("sub").join("..");
    assert_eq!(main, main_wake_event_name(&alt));
    assert_ne!(main, main_wake_event_name(&other));
    assert_ne!(ui, ui_wake_event_name(&other));
    assert_ne!(main, settings_lock_name(&dir));
}

#[test]
fn stats_load_reads_today_and_rolls_over_stale_missing_corrupt() {
    let dir = tmp_dir("stats-load");
    let path = dir.join("stats.json");
    // Missing file: empty current day.
    let missing = load_stats(&path, "2026-12-19");
    assert_eq!(missing, DailyStats::new("2026-12-19"));
    // Corrupt file: empty current day (never carries garbage).
    fs::write(&path, "not json").unwrap();
    let corrupt = load_stats(&path, "2026-12-19");
    assert_eq!(corrupt, DailyStats::new("2026-12-19"));
    // Current-day file: loaded verbatim.
    let mut saved = DailyStats::new("2026-12-19");
    saved.record_notch(4);
    saved.record_distance("Chrome.exe", 480.0);
    saved.record_active(500);
    saved.record_velocity(900.0);
    write_stats(&path, &saved).unwrap();
    let loaded = load_stats(&path, "2026-12-19");
    assert_eq!(loaded, saved);
    assert_eq!(loaded.total_notches, 4);
    assert_eq!(loaded.app_distances.get("chrome"), Some(&480.0));
    // A stale on-disk day rolls over to an empty current day instead of
    // carrying yesterday's totals into today.
    let rolled = load_stats(&path, "2026-12-20");
    assert_eq!(rolled, DailyStats::new("2026-12-20"));
    assert_eq!(rolled.total_notches, 0);
    assert_eq!(rolled.total_scroll_distance_px, 0.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stats_write_is_atomic_pretty_and_roundtrips_legacy_fields() {
    let dir = tmp_dir("stats-write");
    let path = dir.join("stats.json");
    let mut stats = DailyStats::new("2026-12-19");
    stats.record_notch(7);
    stats.record_distance("Code.exe", 300.0);
    stats.peak_velocity = 1234.5;
    write_stats(&path, &stats).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    // Pretty-printed JSON; the never-incremented legacy profile_switches field
    // is no longer emitted, while real stats round-trip.
    assert!(text.contains('\n'), "stats.json should be pretty-printed");
    assert!(!text.contains("profile_switches"), "{text}");
    assert!(text.contains("\"peak_velocity\": 1234.5"), "{text}");
    // No stray temp files left behind; destination stays readable.
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "atomic write left temp files");
    assert_eq!(load_stats(&path, "2026-12-19"), stats);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn file_lock_fallback_serializes_and_times_out() {
    let dir = tmp_dir("file-lock");
    let held = SettingsLock::acquire_file_lock_timeout(&dir, Duration::from_millis(500))
        .expect("first file lock");
    assert!(
        dir.join("settings.lock").exists(),
        "settings.lock should exist"
    );
    let probe_dir = dir.clone();
    let probe = std::thread::spawn(move || {
        // While `held` is alive the second thread must time out, not steal
        // the lock (this is the file-lock fallback path).
        SettingsLock::acquire_file_lock_timeout(&probe_dir, Duration::from_millis(150)).is_some()
    });
    assert!(
        !probe.join().expect("probe thread"),
        "second thread must not acquire while held"
    );
    drop(held);
    // RAII drop released the lock: it must be reacquirable (lock file kept).
    let again = SettingsLock::acquire_file_lock_timeout(&dir, Duration::from_millis(500));
    assert!(again.is_some(), "lock must be reacquirable after RAII drop");
    drop(again);
}

#[test]
fn short_lock_wait_times_out_and_defers_update_without_writing() {
    let dir = tmp_dir("lock-timeout");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let base = AppSettings::default();
    save_settings(&paths.settings, &base).unwrap();

    let held_dir = dir.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let guard = SettingsLock::acquire(&held_dir).expect("holder acquires settings lock");
        ready_tx.send(()).unwrap();
        let _ = release_rx.recv();
        drop(guard);
    });
    ready_rx.recv().unwrap();

    // A short explicit wait gives up bounded and does not bypass the held
    // mutex through the unrelated file lock.
    let started = std::time::Instant::now();
    let got = SettingsLock::acquire_timeout(&dir, Duration::from_millis(80));
    let elapsed = started.elapsed();
    assert!(got.is_none(), "must not acquire a held settings mutex");
    assert!(
        elapsed >= Duration::from_millis(40) && elapsed < Duration::from_secs(2),
        "short lock wait must be bounded (took {elapsed:?})"
    );

    // A short-timeout update fails with WouldBlock instead of writing
    // unlocked, so callers retry via their pending/dirty backoff.
    let started = std::time::Instant::now();
    let err = update_settings_timeout(
        &paths,
        &base,
        |s| s.enabled = !base.enabled,
        Duration::from_millis(80),
    )
    .expect_err("update must defer while lock is held");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "update lock wait must be short"
    );
    assert_eq!(
        load_settings(&paths.settings, &paths).settings.enabled,
        base.enabled,
        "deferred update must not modify settings.json"
    );

    release_tx.send(()).unwrap();
    holder.join().unwrap();
    // Once released the same update succeeds under a short timeout.
    let saved = update_settings_timeout(
        &paths,
        &base,
        |s| s.enabled = !base.enabled,
        Duration::from_millis(500),
    )
    .expect("update after release");
    assert!(matches!(saved, SettingsSaveOutcome::Saved { .. }));
    assert_eq!(
        load_settings(&paths.settings, &paths).settings.enabled,
        !base.enabled
    );
}

fn concurrent_updates(acquire: fn(&Path) -> Option<SettingsLock>, tag: &str) {
    let dir = tmp_dir(tag);
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let base = AppSettings::default();
    save_settings(&paths.settings, &base).unwrap();
    let iters = 30u32;

    // Thread 1 simulates the UI child: each iteration changes step_size_px
    // and diff-merges onto the latest disk settings (preserving runtime fields).
    let paths_ui = paths.clone();
    let base_ui = base.clone();
    let t_ui = std::thread::spawn(move || {
        for i in 0..iters {
            let mut edited = base_ui.clone();
            edited.step_size_px = 100.0 + i as f64;
            let out = update_settings_with(
                &paths_ui,
                &base_ui,
                |s| *s = merge_settings_diff(&base_ui, &edited, s),
                acquire,
            )
            .expect("ui update");
            assert!(
                matches!(out, SettingsSaveOutcome::Saved { .. }),
                "ui update must save"
            );
        }
    });
    // Thread 2 simulates the runtime: overlays `enabled` on the latest disk settings.
    let paths_rt = paths.clone();
    let base_rt = base.clone();
    let t_rt = std::thread::spawn(move || {
        for i in 0..iters {
            let desired = i % 2 == 0;
            let out = update_settings_with(
                &paths_rt,
                &base_rt,
                |s| {
                    s.enabled = desired;
                },
                acquire,
            )
            .expect("runtime update");
            assert!(
                matches!(out, SettingsSaveOutcome::Saved { .. }),
                "runtime update must save"
            );
        }
    });
    t_ui.join().expect("ui thread must not panic");
    t_rt.join().expect("runtime thread must not panic");

    let final_settings = load_settings(&paths.settings, &paths).settings;
    assert_eq!(
        final_settings.step_size_px,
        100.0 + (iters - 1) as f64,
        "UI's last step_size edit must survive runtime toggles"
    );
    assert_eq!(
        final_settings.enabled,
        (iters - 1) % 2 == 0,
        "runtime's last enabled toggle must survive UI merges"
    );
}

#[test]
fn concurrent_update_settings_serializes_default_lock() {
    concurrent_updates(SettingsLock::acquire, "stress-default");
}

#[test]
fn concurrent_update_settings_serializes_file_lock_fallback() {
    concurrent_updates(SettingsLock::acquire_file_lock, "stress-file");
}

// --- Async batch logger tests -------------------------------------------

#[test]
fn async_logger_constants_are_in_target_ranges() {
    assert!(
        (Duration::from_millis(80)..=Duration::from_millis(120)).contains(&LOG_FLUSH_INTERVAL),
        "batch flush interval should be ~80-120 ms, got {LOG_FLUSH_INTERVAL:?}"
    );
    assert!(
        (8 * 1024..=16 * 1024).contains(&LOG_BATCH_MAX_BYTES),
        "batch size threshold should be 8-16 KiB, got {LOG_BATCH_MAX_BYTES}"
    );
    assert!(
        LOG_QUEUE_MAX_LINES >= 1024,
        "queue bound too small for floods"
    );
    assert_eq!(LOG_MAX_BYTES, 4 * 1024 * 1024);
    assert_eq!(LOG_ROTATIONS, 3);
    assert!(LOG_FLUSH_TIMEOUT >= LOG_FLUSH_INTERVAL);
}

#[test]
fn async_log_lines_appear_after_flush_and_keep_order() {
    let dir = tmp_dir("log-async-order");
    let log = dir.join("logs").join("smoothscroll.log");
    let lines: Vec<String> = (0..300).map(|i| format!("[{i}] seq-{i:04}\n")).collect();
    for line in &lines {
        log_async(&log, line);
    }
    assert!(flush_log(), "flush_log must acknowledge queued lines");
    let content = fs::read_to_string(&log).unwrap();
    assert_eq!(
        content,
        lines.concat(),
        "async lines must appear after flush_log in enqueue order"
    );
}

#[test]
fn async_log_lines_appear_promptly_without_explicit_flush() {
    // The worker's ~100 ms batch timer (not just exit flushes) makes a lone
    // line visible while the process is still running, so UI child lines such
    // as "ui: close_requested" show up promptly in live log tails.
    let dir = tmp_dir("log-async-prompt");
    let log = dir.join("smoothscroll.log");
    let marker = "prompt-line-visible-without-flush";
    log_async(&log, &format!("[{marker}]\n"));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if fs::read_to_string(&log)
            .map(|text| text.contains(marker))
            .unwrap_or(false)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "queued line was not flushed by the ~100 ms batch timer"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(flush_log());
}

#[test]
fn async_logger_flushes_at_batch_size_without_explicit_flush() {
    // A 30 s flush interval means only the byte threshold can explain the file
    // appearing inside this short poll window: proves batching flushes by size.
    let dir = tmp_dir("log-async-size");
    let log = dir.join("smoothscroll.log");
    let logger = AsyncLogger::spawn(
        LOG_MAX_BYTES,
        LOG_ROTATIONS,
        Duration::from_secs(30),
        32,
        64,
    );
    let lines: Vec<String> = (0..10).map(|i| format!("line-{i:02} abcdef\n")).collect();
    for line in &lines {
        logger.log(&log, line);
    }
    // Batches flush once pending bytes reach 32; the first batch holds three
    // 15-byte lines (45 bytes) and must land without any flush request.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(meta) = fs::metadata(&log) {
            if meta.len() >= 45 {
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "size-threshold batch was not flushed without an explicit flush"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let partial = fs::read_to_string(&log).unwrap();
    assert!(
        partial.starts_with(&lines[..3].concat()),
        "first size-triggered batch must preserve order: {partial:?}"
    );
    // An explicit flush persists the remaining partial batch, still in order.
    assert!(logger.flush());
    assert_eq!(fs::read_to_string(&log).unwrap(), lines.concat());
}

#[test]
fn async_worker_rotates_and_bounds_generations() {
    // Small worker limits (25-byte rotation threshold, 5 ms flush interval):
    // one line per flush makes each line its own batch, exercising the real
    // worker's rotation-check + append path per batch.
    let dir = tmp_dir("log-async-worker-rotate");
    let nested = dir.join("nested");
    let log = nested.join("smoothscroll.log");
    let logger = AsyncLogger::spawn(25, 3, Duration::from_millis(5), 1024, 64);
    let line = "0123456789\n";
    for _ in 0..4 {
        logger.log(&log, line);
        assert!(logger.flush());
    }
    // 11 -> 22 -> 33 -> rotate (.1 = 33 bytes) + 11.
    assert!(nested.join("smoothscroll.log.1").exists());
    assert_eq!(fs::read_to_string(&log).unwrap(), line);
    for _ in 0..20 {
        logger.log(&log, line);
        assert!(logger.flush());
    }
    assert!(nested.join("smoothscroll.log.3").exists());
    assert!(!nested.join("smoothscroll.log.4").exists());
    for i in 1..=3 {
        let len = fs::metadata(nested.join(format!("smoothscroll.log.{i}")))
            .unwrap()
            .len();
        assert!(
            len <= 25 + line.len() as u64,
            "generation {i} too large: {len}"
        );
    }
}

#[test]
fn async_logger_drops_when_bounded_queue_is_full() {
    let dir = tmp_dir("log-async-drop");
    let log = dir.join("smoothscroll.log");
    // Capacity 0: every line is over the bound, so each must be dropped and
    // counted without touching the filesystem or blocking the caller.
    let logger = AsyncLogger::spawn(
        LOG_MAX_BYTES,
        LOG_ROTATIONS,
        LOG_FLUSH_INTERVAL,
        LOG_BATCH_MAX_BYTES,
        0,
    );
    for i in 0..8 {
        logger.log(&log, &format!("dropped-{i}\n"));
    }
    assert_eq!(logger.dropped(), 8);
    assert!(logger.flush());
    assert!(!log.exists(), "dropped lines must not be persisted");
    // Global helpers must stay panic-free regardless of other tests' state.
    let _ = dropped_log_lines();
    assert!(flush_log());
}

#[test]
fn async_log_rotates_at_real_threshold_via_flush() {
    // End-to-end production-configuration check (> 4 MiB): four flushed
    // 1.1 MiB rounds stay in the current file; the fifth round's first batch
    // sees the file at/over LOG_MAX_BYTES and rotates it to `.1` before
    // appending. Uses 1100 lines/round so the bounded queue (2048) can never
    // fill even if the worker has not drained yet.
    let dir = tmp_dir("log-async-real-rotate");
    let logs = dir.join("logs");
    let log = logs.join("smoothscroll.log");
    let dropped_before = dropped_log_lines();
    let make_line =
        |round: usize, i: usize| -> String { format!("R{round} {i:04} {}\n", "x".repeat(1000)) };
    let mut first_round = String::new();
    for round in 1..=5 {
        for i in 0..1100 {
            let line = make_line(round, i);
            if round == 1 && i == 0 {
                first_round = line.clone();
            }
            log_async(&log, &line);
        }
        assert!(flush_log(), "flush of round {round} must be acknowledged");
    }
    // The rotation check runs before every batch, so once round 4 pushes the
    // file past the threshold the remaining round-4 batches land in the fresh
    // file and round 5 follows them. Exactly one rotation happens in total.
    let current = fs::read_to_string(&log).unwrap();
    assert!(
        current.contains("R5 0000 "),
        "current log must hold round 5 head"
    );
    assert!(
        current.contains("R5 1099 "),
        "current log must hold round 5 tail"
    );
    assert!(
        !current.contains("R1 0000 "),
        "round 1 must have rotated out of the current file"
    );
    assert!(
        !current.contains("R3 1099 "),
        "round 3 (written before the threshold) must have rotated out"
    );
    let previous = fs::read_to_string(logs.join("smoothscroll.log.1")).unwrap();
    assert!(
        previous.contains(&first_round),
        "rotated generation .1 must hold round 1 head"
    );
    assert!(
        previous.contains("R3 1099 "),
        "rotated generation .1 must hold round 3 tail"
    );
    assert!(
        !previous.contains("R5 0000 "),
        "round 5 must not appear in the rotated generation"
    );
    let previous_len = previous.len() as u64;
    assert!(
        previous_len >= LOG_MAX_BYTES && previous_len <= LOG_MAX_BYTES + 32 * 1024,
        "rotated generation should be just over the 4 MiB threshold: {previous_len}"
    );
    assert!(
        !logs.join("smoothscroll.log.2").exists(),
        "only one rotation expected after ~5.5 MiB"
    );
    assert_eq!(
        dropped_log_lines(),
        dropped_before,
        "no lines may be dropped at 1100 lines/round"
    );
}
