//! Unit tests for the config modules (same coverage as the former inline
//! `config.rs` test module, using the root's re-exports).

use super::*;

use super::logging::{
    AsyncLogger, LOG_BATCH_MAX_BYTES, LOG_FLUSH_INTERVAL, LOG_FLUSH_TIMEOUT, LOG_QUEUE_MAX_LINES,
};
use super::settings_io::{initial_language, CORRUPT_BACKUP_KEEP};
use smoothscroll_core::settings::AppSettings;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
    assert_eq!(on_disk["style_default_version"], 6);
    assert_eq!(on_disk["animation_time_ms"], 400.0);
    assert_eq!(on_disk["step_size_px"], 120.0);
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
    assert_eq!(s.style_default_version, 6);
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
    assert_eq!(on_disk["style_default_version"], 6);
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
    assert_eq!(imported.style_default_version, 6);
    assert_eq!(
        (imported.step_size_px, imported.animation_time_ms),
        (120.0, 400.0)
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
    assert!(s.motion_options.physics);
    assert_eq!(
        s.motion_options.precision,
        smoothscroll_core::settings::Precision::Unit
    );
    assert!(s.motion_options.flick_momentum);
    assert!(!s.motion_options.detent_cadence);
    assert_eq!(
        s.motion_mode(),
        smoothscroll_core::settings::MotionMode::Physics
    );
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 6);
    assert_eq!(on_disk["animation_time_ms"], 400.0);
    assert_eq!(on_disk["motion_options"]["physics"], true);
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("v1 Legacy default -> Apple-style Physics 120/400/20/2.5"));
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
    assert_eq!(s.style_default_version, 6);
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
    assert_eq!(s.style_default_version, 6);
    // Feel upgrades to the style-v5 Apple-style Physics default.
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max
        ),
        (120.0, 400.0, 20.0, 2.5)
    );
    assert!(s.motion_options.physics);
    // The default pass-through binding is removed; WeChat is back on Physics.
    assert!(s.app_profile_entry("weixin").is_none());
    assert!(s.app_profiles.is_empty());
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 6);
    assert_eq!(on_disk["app_profiles"], serde_json::json!({}));
    // `AppPaths::log` routes through the async batch logger: flush so the
    // migration log line is on disk before reading it.
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("removed WeChat pass-through"));
}

#[test]
fn v4_stock_physics_default_migrates_to_apple_style_and_persists() {
    let dir = tmp_dir("migrate-v4");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    paths.ensure_dirs().unwrap();
    let v4 = r#"{
      "settings_schema_version": 3,
      "style_default_version": 4,
      "step_size_px": 144,
      "animation_time_ms": 260,
      "max_velocity": 20,
      "acceleration_max": 4,
      "easing_mode": "QuinticOut",
      "motion_options": {"precision": "unit", "physics": true},
      "horizontal_smoothness": true,
      "compositor_pacing": true
    }"#;
    fs::write(&paths.settings, v4).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let s = &loaded.settings;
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
    assert!(s.motion_options.physics);
    let on_disk: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(on_disk["style_default_version"], 6);
    assert_eq!(on_disk["animation_time_ms"], 400.0);
    assert_eq!(on_disk["max_velocity"], 20.0);
    assert_eq!(on_disk["acceleration_max"], 2.5);
    assert!(flush_log());
    assert!(fs::read_to_string(&paths.log_file)
        .unwrap()
        .contains("stock Physics 144/260/20/4 -> Apple-style Physics 120/400/20/2.5"));
    let _ = fs::remove_dir_all(&dir);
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
fn nodurable_atomic_write_replaces_contents_and_leaves_no_tmp_files() {
    // Ephemeral IPC/state writes use the non-durable helper: same atomic
    // old-or-new visibility and cleanup as the durable one, without the fsync
    // that stalled the runtime main loop (audit P2-5).
    let dir = tmp_dir("nodurable-write");
    let target = dir.join("ui-runtime.json");
    write_file_atomic_nodurable(&target, b"{\"v\":1}").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "{\"v\":1}");
    write_file_atomic_nodurable(&target, b"{\"v\":2}").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "{\"v\":2}");
    let names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["ui-runtime.json".to_owned()]);

    // Failed rename (non-empty directory at destination) never deletes the
    // destination and leaves no temp file behind, same as the durable helper.
    let blocker = dir.join("blocked");
    fs::create_dir_all(blocker.join("keep")).unwrap();
    fs::write(blocker.join("keep").join("marker"), "keep").unwrap();
    assert!(write_file_atomic_nodurable(&blocker, b"{}").is_err());
    assert!(blocker.join("keep").join("marker").exists());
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
    assert!(!merged.app_profiles.contains_key("b"));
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
fn saved_outcome_carries_signature_of_the_saved_content() {
    // The Saved outcome returns the content signature computed while the
    // settings lock was still held, so callers never re-hash the file after
    // releasing the lock (audit P2-9).
    let dir = tmp_dir("saved-signature");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let base = AppSettings::default();
    let outcome = update_settings(&paths, &base, |s| s.step_size_px = 175.0).unwrap();
    let (settings, signature) = match outcome {
        SettingsSaveOutcome::Saved {
            settings,
            signature,
        } => (settings, signature),
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected saved"),
    };
    assert_eq!(settings.step_size_px, 175.0);
    assert_eq!(
        signature,
        file_signature(&paths.settings).expect("saved file signature"),
        "outcome signature must describe the saved file content"
    );
    // A later save produces a different signature, so a cached save signature
    // correctly detects that the file changed since.
    let outcome2 = update_settings(&paths, &base, |s| s.step_size_px = 160.0).unwrap();
    match outcome2 {
        SettingsSaveOutcome::Saved {
            settings,
            signature: signature2,
        } => {
            assert_eq!(settings.step_size_px, 160.0);
            assert_eq!(signature2, file_signature(&paths.settings).unwrap());
            assert_ne!(signature2, signature);
        }
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected saved"),
    }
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
fn runtime_cookie_removal_respects_a_newer_owner() {
    // Ownership-checked removal helper remains safe, but runtime cleanup now
    // prefers leaving the cookie for the next runtime to overwrite (no
    // non-atomic check-then-remove race). Startup writes replace a stale cookie
    // and remove it when the write fails so a child cannot read the old token.
    let dir = tmp_dir("cookie-owner");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let first = 0x1111_2222_3333_4444u64;
    let second = 0x5555_6666_7777_8888u64;
    write_runtime_cookie(&paths, first).unwrap();
    write_runtime_cookie_replacing_stale(&paths, second).unwrap();
    assert_eq!(read_runtime_cookie(&paths), Some(second));
    assert!(!remove_runtime_cookie_if_owned(&paths, first));
    assert_eq!(read_runtime_cookie(&paths), Some(second));
    assert!(remove_runtime_cookie_if_owned(&paths, second));
    assert!(read_runtime_cookie(&paths).is_none());
    assert!(!remove_runtime_cookie_if_owned(&paths, second));
}

#[test]
fn shutting_down_marker_roundtrip_and_live_guard() {
    // The shutdown marker is a one-shot file signal read by a second launch;
    // backup export must never overwrite it like other live control files
    // (audit P2-8).
    let dir = tmp_dir("shutdown-marker");
    assert!(!is_shutting_down(&dir));
    write_shutting_down_marker(&dir, 0xabc).unwrap();
    assert!(is_shutting_down(&dir));
    let marker = shutting_down_marker_path(&dir);
    assert_eq!(marker, dir.join(SHUTTING_DOWN_FILE));
    assert!(is_live_config_target(&marker, &dir));
    // Content identifies the shutting-down runtime (diagnostics).
    assert_eq!(fs::read_to_string(&marker).unwrap(), "0000000000000abc\n");
    remove_shutting_down_marker(&dir);
    assert!(!is_shutting_down(&dir));
    assert!(!marker.exists());
}

#[test]
fn ui_closing_marker_is_per_cookie_and_live_guarded() {
    let dir = tmp_dir("ui-closing-marker");
    let a = 0x1111_2222_3333_4444u64;
    let b = 0x5555_6666_7777_8888u64;
    let path_a = ui_closing_marker_path(&dir, a);
    let path_b = ui_closing_marker_path(&dir, b);
    assert_ne!(path_a, path_b);
    assert_ne!(ui_closing_marker_name(a), ui_closing_marker_name(b));
    write_ui_closing_marker(&dir, a).unwrap();
    assert!(path_a.is_file());
    assert!(!path_b.is_file());
    assert!(is_live_config_target(&path_a, &dir));
    remove_ui_closing_marker(&dir, a);
    assert!(!path_a.is_file());
    remove_ui_closing_marker(&dir, b);
}

#[test]
fn migration_persists_and_updates_signature_for_same_launch_legacy_cleanup() {
    let dir = tmp_dir("migration-signature");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let original = r#"{
  "settings_schema_version": 3,
  "style_default_version": 0,
  "step_size_px": 100,
  "animation_time_ms": 500,
  "max_velocity": 15,
  "acceleration_max": 6,
  "touchpad_acceleration_factor": 2.0,
  "some_future_field": 7
}"#;
    fs::write(&paths.settings, original).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    assert!(loaded.write_lock.is_none());
    let text_after_migration = fs::read_to_string(&paths.settings).unwrap();
    assert_ne!(
        text_after_migration, original,
        "old preset config must be migrated on disk"
    );
    assert_eq!(
        loaded.signature,
        file_signature(&paths.settings),
        "loaded signature must reflect the post-migration bytes"
    );
    assert!(
        !text_after_migration.contains("touchpad_acceleration_factor"),
        "migration rewrite drops the legacy key: {text_after_migration}"
    );
    assert!(text_after_migration.contains("some_future_field"));
    // Same-launch legacy cleanup must not mistake the migration write for a
    // concurrent save (no stale-snapshot skip log).
    let cleanup = drop_legacy_persisted_keys(&paths, &loaded);
    assert!(!cleanup.settings_rewritten);
    assert!(flush_log());
    let log = fs::read_to_string(&paths.log_file).unwrap_or_default();
    assert!(
        !log.contains("changed since load"),
        "legacy cleanup must see post-migration signature as unchanged: {log}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wake_event_names_are_stable_distinct_and_config_keyed() {
    let dir = tmp_dir("wake-names");
    let other = tmp_dir("wake-names-other");
    let cookie = 0x1122_3344_5566_7788u64;
    let main = main_wake_event_name(&dir, cookie);
    let ui = ui_wake_event_name(&dir, cookie);
    // Session-local names using the same deterministic config-dir hash as
    // the settings mutex / tray instance key.
    assert!(main.starts_with("Local\\SmoothScrollMainWake_"), "{main}");
    assert!(ui.starts_with("Local\\SmoothScrollUiWake_"), "{ui}");
    assert_ne!(main, ui, "main and UI wake events must be separate");
    assert_eq!(main, main_wake_event_name(&dir, cookie));
    assert_eq!(ui, ui_wake_event_name(&dir, cookie));
    // The per-launch cookie makes the names unpredictable to a process that
    // has not read `runtime-cookie`.
    assert_ne!(main, main_wake_event_name(&dir, cookie ^ 1));
    assert_ne!(ui, ui_wake_event_name(&dir, cookie ^ 1));
    // Same config dir with different spelling/casing/relative parts maps to
    // the same names; a different config dir never shares them.
    let alt = dir.join(".").join("sub").join("..");
    assert_eq!(main, main_wake_event_name(&alt, cookie));
    assert_ne!(main, main_wake_event_name(&other, cookie));
    assert_ne!(ui, ui_wake_event_name(&other, cookie));
    assert_ne!(main, settings_lock_name(&dir));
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
fn nested_named_settings_lock_releases_fully() {
    // Migration persistence acquires the settings lock from inside a caller
    // that may already hold it (update_settings / update_settings_with). The
    // nested acquire must not leak ownership after both guards drop.
    let dir = tmp_dir("nested-lock");
    let outer =
        SettingsLock::acquire_timeout(&dir, Duration::from_millis(500)).expect("outer lock");
    let inner =
        SettingsLock::acquire_timeout(&dir, Duration::from_millis(500)).expect("inner lock");
    drop(inner);
    drop(outer);
    let probe_dir = dir.clone();
    let acquired = std::thread::spawn(move || {
        SettingsLock::acquire_timeout(&probe_dir, Duration::from_millis(500)).is_some()
    })
    .join()
    .expect("probe thread");
    assert!(
        acquired,
        "settings lock still held after nested guards dropped"
    );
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
        (iters - 1).is_multiple_of(2),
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
#[allow(
    clippy::assertions_on_constants,
    reason = "asserts compile-time logger tuning constants stay in range"
)]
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
    assert_eq!(logger.activity_state(), (8, 0));
    assert!(logger.flush());
    // The dropped lines themselves are not persisted, but the worker surfaces
    // the drop count with one marker line on the next flush.
    let content = fs::read_to_string(&log).expect("drop marker must be persisted on flush");
    assert!(
        !content.contains("dropped-"),
        "dropped lines must not be persisted: {content}"
    );
    assert!(
        content.contains("8 line(s) dropped"),
        "drop marker must report the dropped count: {content}"
    );
    assert!(
        content.lines().count() == 1,
        "exactly one drop marker line expected: {content}"
    );
    assert_eq!(logger.activity_state(), (8, 8));
    // A repeated flush with nothing new is a no-op and adds no extra marker.
    assert!(logger.flush());
    assert_eq!(fs::read_to_string(&log).unwrap(), content);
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
        (LOG_MAX_BYTES..=LOG_MAX_BYTES + 32 * 1024).contains(&previous_len),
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

#[test]
fn live_export_guard_normalizes_trailing_dot_and_space_aliases() {
    let dir = tmp_dir("guards-alias");
    // Win32 strips trailing dots/spaces outside the `\\?\` namespace, so
    // `settings.json.` would overwrite the live file; the guard must reject it.
    assert!(is_live_config_target(&dir.join("settings.json."), &dir));
    assert!(is_live_config_target(&dir.join("settings.json "), &dir));
    assert!(is_live_config_target(&dir.join("SETTINGS.JSON."), &dir));
    assert!(is_live_config_target(&dir.join("ui-runtime.json."), &dir));
    assert!(is_live_config_target(&dir.join("runtime-cookie."), &dir));
    assert!(!is_live_config_target(&dir.join("settings.json.bak"), &dir));
    assert!(!is_live_config_target(&dir.join("backup.json."), &dir));
    assert!(!is_live_config_target(
        &tmp_dir("guards-alias-other").join("settings.json."),
        &dir
    ));
}

#[test]
fn file_signature_detects_content_change_with_unchanged_mtime() {
    // R18: polling compares content signatures, so a same-length rewrite whose
    // mtime is preserved (coarse FAT/exFAT timestamps, SMB, clock rollback)
    // must still be detected.
    let dir = tmp_dir("signature");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let mut s = AppSettings {
        step_size_px: 144.0,
        ..AppSettings::default()
    };
    save_settings(&paths.settings, &s).unwrap();
    let sig_before = file_signature(&paths.settings).expect("signature before");
    let mtime_before = fs::metadata(&paths.settings).unwrap().modified().unwrap();
    let len_before = fs::metadata(&paths.settings).unwrap().len();

    s.step_size_px = 145.0;
    save_settings(&paths.settings, &s).unwrap();
    let len_after = fs::metadata(&paths.settings).unwrap().len();
    assert_eq!(len_before, len_after, "test needs a same-length rewrite");
    fs::OpenOptions::new()
        .write(true)
        .open(&paths.settings)
        .unwrap()
        .set_modified(mtime_before)
        .unwrap();
    assert_eq!(
        fs::metadata(&paths.settings).unwrap().modified().unwrap(),
        mtime_before,
        "mtime must stay unchanged for this regression test"
    );
    let sig_after = file_signature(&paths.settings).expect("signature after");
    assert_ne!(sig_before, sig_after);

    // A missing file has no signature (poll keeps current state and retries).
    fs::remove_file(&paths.settings).unwrap();
    assert!(file_signature(&paths.settings).is_none());
}

// --- R16 merge: latest-deleted unknown fields -----------------------------

#[test]
fn merge_does_not_resurrect_latest_deleted_unknown_fields_as_null() {
    use serde_json::json;
    let mut base = AppSettings::default();
    base.extra.insert("future".into(), json!({"a": 1, "b": 2}));
    base.extra.insert("future_scalar".into(), json!(5));
    // Latest on disk deleted both unknown fields (e.g. external edit) and
    // flipped `enabled` (runtime toggle).
    let mut latest = base.clone();
    latest.extra.remove("future");
    latest.extra.remove("future_scalar");
    latest.enabled = !base.enabled;
    // The UI edited an unrelated field.
    let mut edited = base.clone();
    edited.step_size_px = 200.0;
    let merged = merge_settings_diff(&base, &edited, &latest);
    assert_eq!(merged.step_size_px, 200.0);
    assert_eq!(merged.enabled, latest.enabled);
    assert!(
        !merged.extra.contains_key("future"),
        "latest-deleted unknown object field must stay absent: {:?}",
        merged.extra
    );
    assert!(
        !merged.extra.contains_key("future_scalar"),
        "latest-deleted unknown scalar field must stay absent: {:?}",
        merged.extra
    );
    let serialized = serde_json::to_string(&merged).unwrap();
    assert!(
        !serialized.contains("\"future\":null"),
        "must not resurrect deleted unknown field as JSON null: {serialized}"
    );
    assert!(
        !serialized.contains("\"future_scalar\":null"),
        "must not resurrect deleted unknown scalar as JSON null: {serialized}"
    );

    // A field the UI actually changed still follows the UI edit, even when
    // latest deleted it: the UI's explicit change wins.
    let mut edited_changed = base.clone();
    edited_changed
        .extra
        .insert("future".into(), json!({"a": 9}));
    let merged = merge_settings_diff(&base, &edited_changed, &latest);
    assert_eq!(merged.extra.get("future"), Some(&json!({"a": 9})));
}

// --- R19 config-dir fallback and startup-error diagnosability --------------

#[test]
fn default_config_dir_fallback_prefers_localappdata_then_temp_never_cwd() {
    use std::collections::HashMap;
    let temp_fallback = Path::new("Z:\\smoothscroll-fallback-temp");
    let with = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        default_config_dir_with(|key| map.get(key).cloned(), temp_fallback)
    };
    // Normal Windows layout is unchanged.
    assert_eq!(
        with(&[
            ("APPDATA", "C:\\Users\\u\\AppData\\Roaming"),
            ("LOCALAPPDATA", "C:\\Users\\u\\AppData\\Local"),
        ]),
        PathBuf::from("C:\\Users\\u\\AppData\\Roaming")
            .join("SmoothScroll")
            .join("SmoothScroll")
            .join("config")
    );
    // APPDATA absent/blank falls back to LOCALAPPDATA, never cwd/config.
    assert_eq!(
        with(&[
            ("APPDATA", "   "),
            ("LOCALAPPDATA", "C:\\Local"),
            ("TEMP", "C:\\Temp"),
        ]),
        PathBuf::from("C:\\Local")
            .join("SmoothScroll")
            .join("SmoothScroll")
            .join("config")
    );
    assert_eq!(
        with(&[("LOCALAPPDATA", "C:\\Local"), ("TEMP", "C:\\Temp")]),
        PathBuf::from("C:\\Local")
            .join("SmoothScroll")
            .join("SmoothScroll")
            .join("config")
    );
    // Then TEMP / TMP.
    assert_eq!(
        with(&[("TEMP", "C:\\Temp")]),
        PathBuf::from("C:\\Temp")
            .join("SmoothScroll")
            .join("config")
    );
    assert_eq!(
        with(&[("TMP", "C:\\Tmp")]),
        PathBuf::from("C:\\Tmp").join("SmoothScroll").join("config")
    );
    // Last resort is the provided temp fallback (never a cwd-relative `config`).
    let fallback = with(&[]);
    assert_eq!(fallback, temp_fallback.join("SmoothScroll").join("config"));
}

#[test]
fn fallback_startup_error_log_appends_unified_timestamp_lines() {
    let dir = tmp_dir("fallback-log");
    let log_path = fallback_startup_log_path(&dir);
    assert_eq!(log_path, dir.join(FALLBACK_STARTUP_LOG_NAME));
    write_fallback_startup_line(&dir, "cannot create config directory: denied").unwrap();
    write_fallback_startup_line(&dir, "second failure").unwrap();
    let text = fs::read_to_string(&log_path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    for line in &lines {
        let (stamp, _) = line
            .strip_prefix('[')
            .and_then(|rest| rest.split_once("] "))
            .expect("fallback line carries the [unix-ms] prefix");
        assert!(
            stamp.parse::<u64>().unwrap() > 1_600_000_000_000,
            "fallback log must use unix milliseconds: {line}"
        );
    }
    assert!(lines[0].ends_with("cannot create config directory: denied"));
    assert!(lines[1].ends_with("second failure"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fallback_startup_error_log_rotates_and_stays_bounded() {
    let dir = tmp_dir("fallback-log-rotate");
    let log_path = fallback_startup_log_path(&dir);
    let max = super::paths::FALLBACK_STARTUP_LOG_MAX_BYTES;
    // Write enough lines to exceed the cap more than once.
    let payload = "x".repeat(120);
    let writes = (max / 120) as usize + 200;
    for _ in 0..writes {
        write_fallback_startup_line(&dir, &payload).unwrap();
    }
    let rotated = log_path.with_file_name(format!("{}.1", FALLBACK_STARTUP_LOG_NAME));
    assert!(
        rotated.is_file(),
        "overflowing the fallback startup log must rotate a generation"
    );
    let current_len = fs::metadata(&log_path).unwrap().len();
    let rotated_len = fs::metadata(&rotated).unwrap().len();
    assert!(
        current_len <= max + 256 && rotated_len <= max + 256,
        "both fallback log generations must stay capped (current={current_len}, rotated={rotated_len}, max={max})"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- R26 drive-relative config dir and fresh-install language --------------

#[test]
fn drive_relative_config_dir_is_detected() {
    for value in ["C:foo", "c:foo\\bar", "C:", "Z:relative", "D:.\\config"] {
        assert!(is_drive_relative_config_dir(value), "{value:?}");
    }
    for value in [
        "C:\\foo",
        "c:/foo",
        "C:\\",
        "\\\\server\\share\\config",
        "\\\\?\\C:\\foo",
        "relative\\dir",
        ".\\config",
        "",
    ] {
        assert!(!is_drive_relative_config_dir(value), "{value:?}");
    }
}

#[test]
fn fresh_install_language_prefers_os_ui_language_then_lang_env() {
    assert_eq!(initial_language(Some("zh-CN"), None), "zh");
    assert_eq!(initial_language(Some("zh-TW"), Some("en_US.UTF-8")), "zh");
    assert_eq!(initial_language(Some("de-DE"), None), "de");
    assert_eq!(initial_language(Some("pt-BR"), None), "pt-BR");
    assert_eq!(initial_language(Some("pt-PT"), None), "pt-BR");
    assert_eq!(initial_language(Some("en-US"), Some("zh_CN.UTF-8")), "en");
    assert_eq!(initial_language(Some("xx-YY"), Some("zh_CN.UTF-8")), "zh");
    assert_eq!(initial_language(Some("  "), Some("de_DE")), "de");
    assert_eq!(initial_language(None, Some("zh_CN.UTF-8")), "zh");
    assert_eq!(initial_language(None, Some("fr_FR.UTF-8")), "fr");
    assert_eq!(initial_language(None, Some("en_US.UTF-8")), "en");
    assert_eq!(initial_language(None, Some("C")), "en");
    assert_eq!(initial_language(None, None), "en");
}

// --- R24a missing write-locked settings confirmation ------------------------

#[test]
fn missing_write_locked_settings_needs_two_ticks_and_resets() {
    let dir = tmp_dir("missing-locked");
    let path = dir.join("settings.json");
    assert!(
        !missing_write_locked_confirmed(&path),
        "first missing tick only arms confirmation"
    );
    assert!(
        missing_write_locked_confirmed(&path),
        "second consecutive missing tick confirms the deletion"
    );
    assert!(
        !missing_write_locked_confirmed(&path),
        "confirmation consumes the state; a later single tick is not enough"
    );
    // The file coming back resets any armed tick.
    fs::write(&path, "{}").unwrap();
    assert!(!missing_write_locked_confirmed(&path));
    fs::remove_file(&path).unwrap();
    assert!(!missing_write_locked_confirmed(&path));
    assert!(missing_write_locked_confirmed(&path));
    // Explicit reset disarms.
    reset_missing_write_locked_confirmation(&path);
    assert!(!missing_write_locked_confirmed(&path));
    let _ = fs::remove_dir_all(&dir);
}

// --- R20 read-only (`--ui-only`) settings load ------------------------------

const OLD_PRESET_CONFIG: &str = r#"{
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

#[test]
fn read_only_load_migrates_in_memory_without_rewriting_old_preset_config() {
    let dir = tmp_dir("readonly-migrate");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    fs::write(&paths.settings, OLD_PRESET_CONFIG).unwrap();
    let loaded = load_settings_read_only(&paths.settings, &paths);
    let s = &loaded.settings;
    // In-memory migration is applied exactly like the normal load...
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
    assert!(s.motion_options.physics);
    assert!(loaded.write_lock.is_none());
    assert!(loaded.loaded_from_disk);
    // ...but the config file stays byte-identical and no backup appears.
    assert_eq!(
        fs::read_to_string(&paths.settings).unwrap(),
        OLD_PRESET_CONFIG,
        "read-only load must not persist the migration"
    );
    let names = dir_entries(&dir);
    assert!(
        names
            .iter()
            .all(|n| !n.starts_with("settings.corrupt-") && !n.starts_with("settings.unreadable-")),
        "read-only load must not create backups: {names:?}"
    );
    assert!(flush_log());
    let log = fs::read_to_string(&paths.log_file).unwrap_or_default();
    assert!(
        log.contains("read-only preview"),
        "migration in read-only mode must be logged as preview-only: {log}"
    );
    assert!(
        !log.contains("not persisted now"),
        "read-only load must not log the normal lock-busy retry message: {log}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_only_load_does_not_back_up_corrupt_or_non_utf8_settings() {
    let dir = tmp_dir("readonly-corrupt");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let corrupt = "{ not valid json";
    fs::write(&paths.settings, corrupt).unwrap();
    let loaded = load_settings_read_only(&paths.settings, &paths);
    let lock = loaded.write_lock.expect("corrupt write lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(
        lock.backup.is_none(),
        "read-only preview must not write a corrupt backup"
    );
    assert_eq!(fs::read_to_string(&paths.settings).unwrap(), corrupt);

    // Non-UTF8 payload: same read-only behavior (in-memory lock, no backup).
    let non_utf8 = [0xff, 0xfe, 0x00, 0x80];
    fs::write(&paths.settings, non_utf8).unwrap();
    let loaded = load_settings_read_only(&paths.settings, &paths);
    let lock = loaded.write_lock.expect("non-utf8 write lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(lock.backup.is_none());
    assert_eq!(fs::read(&paths.settings).unwrap(), non_utf8);

    let names = dir_entries(&dir);
    assert!(
        names
            .iter()
            .all(|n| !n.starts_with("settings.corrupt-") && !n.starts_with("settings.unreadable-")),
        "read-only preview must not create backups: {names:?}"
    );
    assert!(flush_log());
    let log = fs::read_to_string(&paths.log_file).unwrap_or_default();
    assert!(log.contains("read-only preview"), "{log}");
    assert!(
        !log.contains("backed up to"),
        "read-only preview must not claim a backup: {log}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- R14 corrupt/unreadable backup retention, dedup and log accuracy --------

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn corrupt_backup_names(dir: &Path, tag: &str) -> Vec<String> {
    let prefix = format!("settings.{tag}-");
    dir_entries(dir)
        .into_iter()
        .filter(|name| name.starts_with(&prefix) && name.ends_with(".json"))
        .collect()
}

#[test]
fn corrupt_backups_are_deduplicated_and_pruned_per_tag() {
    let dir = tmp_dir("corrupt-retention");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    // Repeated `load_settings` of the same corrupt payload (every UI-child
    // startup re-runs it) reuses the identical backup instead of piling up.
    fs::write(&paths.settings, "{ not json").unwrap();
    let first = load_settings(&paths.settings, &paths)
        .write_lock
        .unwrap()
        .backup
        .expect("backup");
    let second = load_settings(&paths.settings, &paths)
        .write_lock
        .unwrap()
        .backup
        .expect("backup");
    assert_eq!(
        first, second,
        "identical corrupt payload must reuse its backup"
    );
    assert_eq!(corrupt_backup_names(&dir, "corrupt").len(), 1);
    let original_name = first.file_name().unwrap().to_string_lossy().into_owned();

    // Distinct corrupt payloads accumulate but retention prunes to the newest
    // CORRUPT_BACKUP_KEEP per tag.
    for i in 0..8 {
        fs::write(&paths.settings, format!("{{ not json {i}")).unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        let backup = loaded.write_lock.unwrap().backup.expect("backup");
        assert!(backup.exists(), "returned backup must survive pruning");
    }
    let names = corrupt_backup_names(&dir, "corrupt");
    assert_eq!(
        names.len(),
        CORRUPT_BACKUP_KEEP,
        "retention must keep the last {CORRUPT_BACKUP_KEEP} backups: {names:?}"
    );
    let mut contents: Vec<String> = names
        .iter()
        .map(|name| fs::read_to_string(dir.join(name)).unwrap())
        .collect();
    contents.sort();
    assert!(
        !contents.iter().any(|c| c == "{ not json"),
        "oldest payload/backup must have been pruned: {names:?}"
    );
    for i in 3..8 {
        let expected = format!("{{ not json {i}");
        assert!(
            contents.iter().any(|c| c == &expected),
            "payload {expected:?} missing from retained backups {names:?}"
        );
    }
    assert!(
        !names.contains(&original_name),
        "original backup should have aged out: {names:?}"
    );

    // Tags are pruned independently: unreadable backups are not counted
    // against corrupt ones.
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn startup_non_utf8_is_tagged_corrupt_without_retry_wording_and_backed_up() {
    let dir = tmp_dir("startup-nonutf8");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let payload = [0xff, 0xfe, 0x00, 0x80, b'{'];
    fs::write(&paths.settings, payload).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let lock = loaded.write_lock.expect("corrupt lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    let backup = lock.backup.expect("backup path");
    assert!(backup.exists());
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("settings.corrupt-"),
        "startup non-UTF8 must use the corrupt tag: {}",
        backup.display()
    );
    assert_eq!(fs::read(&backup).unwrap(), payload);
    assert!(
        corrupt_backup_names(&dir, "unreadable").is_empty(),
        "non-UTF8 startup payload must not be tagged unreadable"
    );
    assert!(flush_log());
    let log = fs::read_to_string(&paths.log_file).unwrap_or_default();
    assert!(log.contains("not valid UTF-8"), "{log}");
    assert!(
        !log.contains("after retries"),
        "non-UTF8 startup must not claim retries that never happened: {log}"
    );
    assert!(log.contains("backed up to"), "{log}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_startup_logs_could_not_back_up_and_writes_no_backup() {
    let dir = tmp_dir("startup-unreadable");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    // A directory at `settings.json` cannot be read by `fs::read_to_string`
    // (and is not InvalidData): the read retries fail and the backup copy
    // cannot read the source either.
    fs::create_dir_all(paths.settings.join("child")).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    let lock = loaded.write_lock.expect("write lock");
    assert_eq!(lock.kind, WriteLockKind::Corrupt);
    assert!(
        lock.backup.is_none(),
        "no backup path may be reported when the copy failed"
    );
    assert!(
        corrupt_backup_names(&dir, "unreadable").is_empty()
            && corrupt_backup_names(&dir, "corrupt").is_empty(),
        "a failed backup must not leave a backup file"
    );
    assert!(flush_log());
    let log = fs::read_to_string(&paths.log_file).unwrap_or_default();
    assert!(log.contains("after retries"), "{log}");
    assert!(
        log.contains("could not back up"),
        "failed backup must be logged accurately: {log}"
    );
    assert!(
        !log.contains("backed up to"),
        "failed backup must not be logged as successful: {log}"
    );
    let _ = fs::remove_dir_all(&dir);
}

// --- R24c live export guard: logs/ + canonicalized target names ------------

#[test]
fn live_export_guard_covers_logs_and_canonicalized_target_names() {
    let dir = tmp_dir("guards-logs");
    let logs = dir.join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("smoothscroll.log"), "log").unwrap();
    fs::write(logs.join("panic.log"), "panic").unwrap();
    // Every direct child of `<config>/logs/` is live log state.
    assert!(is_live_config_target(&logs.join("smoothscroll.log"), &dir));
    assert!(is_live_config_target(
        &logs.join("smoothscroll.log.2"),
        &dir
    ));
    assert!(is_live_config_target(&logs.join("panic.log"), &dir));
    assert!(is_live_config_target(&logs.join("anything.log"), &dir));
    assert!(is_live_config_target(
        &dir.join("backups")
            .join("..")
            .join("logs")
            .join("smoothscroll.log"),
        &dir
    ));
    // Canonicalized dir spellings (`\\?\C:\...` on Windows) still match in
    // both directions (target canonicalized / config dir canonicalized).
    let canonical_dir = fs::canonicalize(&dir).unwrap();
    assert!(is_live_config_target(
        &canonical_dir.join("settings.json"),
        &dir
    ));
    assert!(is_live_config_target(
        &dir.join("settings.json"),
        &canonical_dir
    ));
    assert!(is_live_config_target(
        &canonical_dir.join("logs").join("smoothscroll.log"),
        &dir
    ));
    assert!(is_live_config_target(
        &canonical_dir.join("logs").join("panic.log.1"),
        &canonical_dir
    ));
    // Reserved live control/state names (including the parent-liveness lock).
    assert!(is_live_config_target(&dir.join("quit-request"), &dir));
    assert!(is_live_config_target(
        &dir.join("second-instance.json"),
        &dir
    ));
    assert!(is_live_config_target(
        &dir.join("runtime-parent-0123456789abcdef.lock"),
        &dir
    ));
    // Non-live targets remain exportable.
    assert!(!is_live_config_target(
        &dir.join("backups").join("settings.json"),
        &dir
    ));
    assert!(!is_live_config_target(&dir.join("backup.json"), &dir));
    assert!(!is_live_config_target(
        &dir.join("logs-backup").join("smoothscroll.log"),
        &dir
    ));
    assert!(!is_live_config_target(
        &dir.join("runtime-parent-note.txt"),
        &dir
    ));
    let _ = fs::remove_dir_all(&dir);
}

// --- R23/R26 orphan temp + unheld parent-lock sweep -------------------------

#[test]
fn stale_temp_and_unheld_parent_lock_files_are_swept() {
    let dir = tmp_dir("sweep");
    let old = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    let stale_tmp = dir.join(".settings.json.tmp-123-abc-0");
    let fresh_tmp = dir.join(".ui-runtime.json.tmp-123-def-1");
    let stale_lock = dir.join("runtime-parent-0000000000000001.lock");
    let held_lock = dir.join("runtime-parent-0000000000000002.lock");
    let settings_file = dir.join("settings.json");
    for (path, aged) in [
        (&stale_tmp, true),
        (&fresh_tmp, false),
        (&stale_lock, true),
        (&held_lock, true),
        (&settings_file, true),
    ] {
        fs::write(path, "x").unwrap();
        if aged {
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
    }
    let held_guard =
        smoothscroll_platform::acquire_file_lock(&held_lock, Duration::from_millis(200))
            .expect("hold the live parent lock");
    let removed =
        sweep_stale_runtime_files(&dir, SystemTime::now(), Duration::from_secs(24 * 60 * 60));
    assert!(!stale_tmp.exists(), "stale temp file must be swept");
    assert!(fresh_tmp.exists(), "fresh temp file must be kept");
    assert!(
        !stale_lock.exists(),
        "unheld stale parent lock must be swept"
    );
    assert!(held_lock.exists(), "held parent lock must be kept");
    assert!(
        settings_file.exists(),
        "live settings.json must never be swept"
    );
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert!(removed.contains(&stale_tmp) && removed.contains(&stale_lock));
    drop(held_guard);
    let _ = fs::remove_dir_all(&dir);
}

// --- R21 unified timestamps + drop marker + flush dedup ---------------------

#[test]
fn log_timestamps_share_one_unix_millisecond_base() {
    use crate::shared::Shared;
    let dir = tmp_dir("log-timestamps");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let shared = Shared::new(
        AppSettings::default(),
        None,
        dir.clone(),
        paths.log_file.clone(),
    );
    let before = super::logging::unix_ms_now();
    paths.log("paths-log-line");
    shared.log("shared-log-line");
    assert!(flush_log());
    let after = super::logging::unix_ms_now();
    let text = fs::read_to_string(&paths.log_file).unwrap();
    let mut stamps = Vec::new();
    for line in text.lines() {
        let (stamp, msg) = line
            .strip_prefix('[')
            .and_then(|rest| rest.split_once("] "))
            .expect("[unix-ms] prefix");
        let stamp: u64 = stamp.parse().expect("numeric unix-ms timestamp");
        assert!(
            (before.saturating_sub(1_000)..=after.saturating_add(1_000)).contains(&stamp),
            "timestamp {stamp} is not unix milliseconds near [{before}, {after}]: {line}"
        );
        assert!(
            msg == "paths-log-line" || msg == "shared-log-line",
            "unexpected line: {line}"
        );
        stamps.push(stamp);
    }
    assert_eq!(stamps.len(), 2, "{text}");
    // Both paths use the same wall-clock base (not monotonic ms / unix seconds).
    assert!(stamps.iter().all(|s| *s > 1_600_000_000_000), "{text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn async_logger_counts_send_failures_and_persists_synchronously() {
    let dir = tmp_dir("log-send-fail");
    let log = dir.join("smoothscroll.log");
    // Worker receiver already closed: the enqueue fails, is counted as a send
    // failure and falls back to a synchronous append so the line is not lost.
    let logger = AsyncLogger::disconnected_for_test(8);
    logger.log(&log, "[1] send-failure-line\n");
    assert_eq!(logger.dropped(), 1, "failed send must be counted");
    assert!(!logger.flush(), "flush must report an unreachable worker");
    assert_eq!(fs::read_to_string(&log).unwrap(), "[1] send-failure-line\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repeated_flush_without_new_lines_is_a_noop() {
    let dir = tmp_dir("log-flush-noop");
    let log = dir.join("smoothscroll.log");
    let logger = AsyncLogger::spawn(
        LOG_MAX_BYTES,
        LOG_ROTATIONS,
        LOG_FLUSH_INTERVAL,
        LOG_BATCH_MAX_BYTES,
        16,
    );
    logger.log(&log, "[1] one\n");
    assert!(logger.flush());
    assert_eq!(logger.activity_state(), (1, 1));
    let started = std::time::Instant::now();
    assert!(
        logger.flush(),
        "a duplicate flush with nothing new succeeds"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "duplicate flush must not wait on the worker: {:?}",
        started.elapsed()
    );
    assert_eq!(logger.activity_state(), (1, 1));
    assert_eq!(fs::read_to_string(&log).unwrap(), "[1] one\n");
    // New activity after a flush is persisted by the next flush.
    logger.log(&log, "[2] two\n");
    assert_eq!(logger.activity_state(), (2, 1));
    assert!(logger.flush());
    assert_eq!(logger.activity_state(), (2, 2));
    assert_eq!(fs::read_to_string(&log).unwrap(), "[1] one\n[2] two\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn timed_out_flush_is_recorded_so_the_defensive_second_flush_does_not_wait_again() {
    // P3 flush timeout accounting: a flush that timed out (or whose worker is
    // gone) records the attempted activity target. The defensive second flush
    // at exit (main after cleanup / UI child after its own flush) for the same
    // lines then sees flushed == activity and returns immediately instead of
    // paying another full LOG_FLUSH_TIMEOUT.
    let dir = tmp_dir("log-flush-timeout");
    let log = dir.join("smoothscroll.log");
    // Worker receiver closed: enqueue fails synchronously and counts activity.
    let logger = AsyncLogger::disconnected_for_test(8);
    logger.log(&log, "[1] line\n");
    assert_eq!(logger.activity_state(), (1, 0));
    // Simulate the first flush timing out for activity=1: the attempted target
    // must be recorded even without an acknowledgement.
    logger.record_timeout_for_test(1);
    assert_eq!(logger.activity_state(), (1, 1));
    // Defensive second flush for the same activity is now a no-op: it does not
    // touch the (dead) worker and returns true immediately instead of reporting
    // failure / waiting another full timeout.
    let started = std::time::Instant::now();
    assert!(
        logger.flush(),
        "repeated flush after a recorded timeout must be a no-op"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "defensive second flush must not wait again: {:?}",
        started.elapsed()
    );
    assert_eq!(logger.activity_state(), (1, 1));
    // New activity enqueued after the timeout still gets a fresh flush attempt
    // (which reports failure here because the worker is unreachable).
    logger.log(&log, "[2] later\n");
    assert_eq!(logger.activity_state(), (2, 1));
    assert!(!logger.flush());
    // Recording an older target never regresses the recorded activity.
    logger.record_timeout_for_test(1);
    assert_eq!(
        logger.activity_state().1,
        1,
        "a stale timeout target must not lower the recorded flushed activity"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nested_unknown_fields_survive_load_save_update_and_merge() {
    // S-1 + R16 end-to-end through the app config layer: unknown fields inside
    // motion_options / modifier_passthrough / profiles / device_profiles /
    // monitor_profiles / app_monitor_profiles must survive load, save, a
    // merged UI+runtime save and `update_settings`, and a nested unknown field
    // deleted on disk must not come back as null.
    use serde_json::{json, Value};
    let dir = tmp_dir("nested-extras");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
    let raw = json!({
        "settings_schema_version": 3,
        "style_default_version": 4,
        "step_size_px": 150.0,
        "enabled": true,
        "future_top": {"keep": true},
        "motion_options": {
            "precision": "unit",
            "physics": true,
            "future_motion": 9
        },
        "modifier_passthrough": {
            "ctrl": false,
            "alt": false,
            "clear_inertia_on_press": true,
            "future_mod": "x"
        },
        "profiles": [{"id": "p1", "name": "P1", "future_profile": 7}],
        "device_profiles": [{"device_key": "vid_1", "future_dev": 8}],
        "monitor_profiles": [{
            "device_name": r"\\.\DISPLAY1",
            "friendly_name": "Main",
            "profile_id": "p1",
            "future_mon": 5
        }],
        "app_monitor_profiles": [{
            "process_name": "chrome.exe",
            "device_name": r"\\.\DISPLAY1",
            "friendly_name": "Main",
            "profile_id": "p1",
            "future_appmon": 6
        }]
    });
    fs::write(&paths.settings, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    let loaded = load_settings(&paths.settings, &paths);
    assert!(loaded.write_lock.is_none());
    let s = loaded.settings;
    assert_eq!(s.motion_options.extra.get("future_motion"), Some(&json!(9)));
    assert_eq!(
        s.modifier_passthrough.extra.get("future_mod"),
        Some(&json!("x"))
    );
    assert_eq!(s.profiles[0].extra.get("future_profile"), Some(&json!(7)));
    assert_eq!(
        s.device_profiles[0].extra.get("future_dev"),
        Some(&json!(8))
    );
    assert_eq!(
        s.monitor_profiles[0].extra.get("future_mon"),
        Some(&json!(5))
    );
    assert_eq!(
        s.app_monitor_profiles[0].extra.get("future_appmon"),
        Some(&json!(6))
    );
    assert_eq!(s.extra.get("future_top"), Some(&json!({"keep": true})));

    // Plain save round-trip keeps every nested unknown field.
    save_settings(&paths.settings, &s).unwrap();
    let saved: Value = serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(saved["motion_options"]["future_motion"], json!(9));
    assert_eq!(saved["modifier_passthrough"]["future_mod"], json!("x"));
    assert_eq!(saved["profiles"][0]["future_profile"], json!(7));
    assert_eq!(saved["device_profiles"][0]["future_dev"], json!(8));
    assert_eq!(saved["monitor_profiles"][0]["future_mon"], json!(5));
    assert_eq!(saved["app_monitor_profiles"][0]["future_appmon"], json!(6));
    assert_eq!(saved["future_top"], json!({"keep": true}));

    // UI edit + concurrent runtime toggle merged: nested extras survive and a
    // latest-only nested unknown field added on disk is kept.
    let base = s.clone();
    let mut edited = s.clone();
    edited.step_size_px = 160.0;
    edited.motion_options.physics = !s.motion_options.physics;
    let mut latest = s.clone();
    latest.enabled = !s.enabled;
    latest
        .motion_options
        .extra
        .insert("future_latest".into(), json!(11));
    let merged = merge_settings_diff(&base, &edited, &latest);
    assert_eq!(merged.enabled, latest.enabled);
    assert_eq!(merged.step_size_px, 160.0);
    assert_eq!(merged.motion_options.physics, edited.motion_options.physics);
    assert_eq!(
        merged.motion_options.extra.get("future_motion"),
        Some(&json!(9))
    );
    assert_eq!(
        merged.motion_options.extra.get("future_latest"),
        Some(&json!(11))
    );
    assert_eq!(
        merged.profiles[0].extra.get("future_profile"),
        Some(&json!(7))
    );
    assert_eq!(merged.extra.get("future_top"), Some(&json!({"keep": true})));

    // R16 + S-1: a nested unknown field deleted on disk while the UI edits a
    // different field of the same object stays absent (never resurrected as null).
    let mut latest_deleted = s.clone();
    latest_deleted.motion_options.extra.remove("future_motion");
    latest_deleted
        .modifier_passthrough
        .extra
        .remove("future_mod");
    let mut edited_other = s.clone();
    edited_other.motion_options.detent_cadence = !s.motion_options.detent_cadence;
    let merged = merge_settings_diff(&s, &edited_other, &latest_deleted);
    assert!(
        !merged.motion_options.extra.contains_key("future_motion"),
        "deleted nested unknown field must not be resurrected"
    );
    assert!(
        !merged.modifier_passthrough.extra.contains_key("future_mod"),
        "deleted nested unknown field must not be resurrected"
    );
    assert_eq!(
        merged.motion_options.detent_cadence,
        edited_other.motion_options.detent_cadence
    );

    // `update_settings` read-modify-write also preserves nested extras.
    let outcome = update_settings(&paths, &s, |st| st.enabled = !st.enabled).unwrap();
    let saved_settings = match outcome {
        SettingsSaveOutcome::Saved { settings, .. } => settings,
        SettingsSaveOutcome::WriteLocked { .. } => panic!("expected a saved update"),
    };
    assert_eq!(
        saved_settings.motion_options.extra.get("future_motion"),
        Some(&json!(9))
    );
    let saved2: Value =
        serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
    assert_eq!(saved2["profiles"][0]["future_profile"], json!(7));
    assert_eq!(saved2["modifier_passthrough"]["future_mod"], json!("x"));
    assert_eq!(saved2["monitor_profiles"][0]["future_mon"], json!(5));
    assert_eq!(saved2["app_monitor_profiles"][0]["future_appmon"], json!(6));
    assert_eq!(saved2["future_top"], json!({"keep": true}));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn loaded_settings_signature_is_same_source_as_the_read() {
    // R-4: the startup change-detection signature must come from the exact
    // bytes the load read (never a separate post-load hash, which could cache a
    // newer concurrent save's signature while the in-memory settings stay
    // older). Missing files have no signature; clean, corrupt and poll loads
    // all expose the signature of the bytes they actually observed.
    let dir = tmp_dir("loaded-signature");
    let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));

    // Missing file: no signature (runtime keeps `settings_sig = None`).
    let loaded = load_settings(&paths.settings, &paths);
    assert!(!loaded.loaded_from_disk);
    assert!(loaded.signature.is_none());

    // Clean file: startup load and poll load both carry the file-signature of
    // exactly the bytes read.
    let settings = AppSettings {
        step_size_px: 175.0,
        ..AppSettings::default()
    };
    save_settings(&paths.settings, &settings).unwrap();
    let loaded = load_settings(&paths.settings, &paths);
    assert_eq!(loaded.signature, file_signature(&paths.settings));
    assert!(loaded.signature.is_some());
    let polled = load_settings_for_poll(&paths.settings, &paths).expect("poll loads clean file");
    assert_eq!(polled.signature, file_signature(&paths.settings));
    assert_eq!(polled.signature, loaded.signature);

    // A later concurrent-style rewrite changes the signature (so a cached
    // startup signature detects the change and reloads the newer settings).
    let mut rewritten = settings.clone();
    rewritten.step_size_px = 321.0;
    save_settings(&paths.settings, &rewritten).unwrap();
    let newer = load_settings(&paths.settings, &paths);
    assert_ne!(newer.signature, loaded.signature);
    assert_eq!(newer.signature, file_signature(&paths.settings));

    // Corrupt startup: the corrupt-lock result still carries the corrupt
    // bytes' signature (so a cached startup sig does not make the first poll
    // look like an unrelated new change).
    fs::write(&paths.settings, "{not json").unwrap();
    let corrupt = load_settings(&paths.settings, &paths);
    assert!(corrupt.write_lock.is_some());
    assert_eq!(corrupt.signature, file_signature(&paths.settings));
    let _ = fs::remove_dir_all(&dir);
}
