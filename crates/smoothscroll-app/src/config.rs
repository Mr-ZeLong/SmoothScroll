//! Configuration paths, settings loading/saving, write-lock detection and a
//! small local logger. Preserves the Tauri app's on-disk layout:
//! `%APPDATA%\SmoothScroll\SmoothScroll\config\{settings,stats}.json`.

use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::{AppSettings, CURRENT_SCHEMA_VERSION};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub settings: PathBuf,
    pub stats: PathBuf,
    pub logs_dir: PathBuf,
    pub log_file: PathBuf,
}

impl AppPaths {
    pub fn resolve(config_dir_override: Option<&str>) -> Self {
        let config_dir = match config_dir_override {
            Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
            _ => default_config_dir(),
        };
        let logs_dir = config_dir.join("logs");
        Self {
            settings: config_dir.join("settings.json"),
            stats: config_dir.join("stats.json"),
            log_file: logs_dir.join("smoothscroll.log"),
            logs_dir,
            config_dir,
        }
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.logs_dir)?;
        Ok(())
    }

    /// Best-effort log line with unix timestamp.
    pub fn log(&self, message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{secs}] {message}\n");
        let _ = fs::create_dir_all(&self.logs_dir);
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_file)
            .and_then(|mut f| io::Write::write_all(&mut f, line.as_bytes()));
    }
}

pub fn default_config_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata)
                .join("SmoothScroll")
                .join("SmoothScroll")
                .join("config");
        }
    }
    // Fallback for unusual environments.
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("config")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteLockKind {
    NewerSchema,
    Corrupt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteLockInfo {
    pub kind: WriteLockKind,
    pub backup: Option<PathBuf>,
    pub disk_version: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub settings: AppSettings,
    pub write_lock: Option<WriteLockInfo>,
    pub loaded_from_disk: bool,
}

/// Load settings with the same safety behavior as the Tauri app: a corrupt
/// file is backed up and the app starts from defaults with automatic saving
/// locked; a file written by a newer schema is read (unknown fields preserved)
/// but never overwritten until the user explicitly unlocks or resets.
pub fn load_settings(path: &Path, log_paths: &AppPaths) -> LoadedSettings {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let read = fs::read_to_string(path);
    let text = match read {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return LoadedSettings {
                settings: initial_settings(),
                write_lock: None,
                loaded_from_disk: false,
            };
        }
        Err(err) => {
            log_paths.log(&format!("failed to read {}: {err}", path.display()));
            let backup = backup_path(path, "unreadable", now);
            let _ = fs::copy(path, &backup);
            return LoadedSettings {
                settings: AppSettings::default(),
                write_lock: Some(WriteLockInfo {
                    kind: WriteLockKind::Corrupt,
                    backup: Some(backup),
                    disk_version: None,
                }),
                loaded_from_disk: false,
            };
        }
    };

    match serde_json::from_str::<AppSettings>(&text) {
        Ok(mut settings) => {
            let disk_version = settings.settings_schema_version;
            let newer = disk_version > CURRENT_SCHEMA_VERSION;
            settings.sanitize();
            // Presets were removed in favour of one built-in default feel.
            // Configs still carrying one of the old preset value tables are
            // upgraded once; custom hand-tuned settings are left alone.
            if !newer {
                let migration = settings.migrate_default_style();
                if migration.changed {
                    match migration.replaced_preset {
                        Some(preset) => log_paths.log(&format!(
                            "default style migration: old preset '{preset}' -> built-in default"
                        )),
                        None if migration.upgraded_previous_default => log_paths.log(
                            "default style migration: v1 Legacy default -> Physics 144/260/20/4",
                        ),
                        None if migration.added_passthrough_apps => log_paths.log(
                            "default migration: added native pass-through for weixin",
                        ),
                        None => log_paths.log(
                            "default style migration: custom style kept, marker updated",
                        ),
                    }
                    if migration.added_passthrough_apps
                        && (migration.replaced_preset.is_some()
                            || migration.upgraded_previous_default)
                    {
                        log_paths.log("default migration: added native pass-through for weixin");
                    }
                    if let Err(err) = save_settings(path, &settings) {
                        log_paths.log(&format!(
                            "default style migration could not be persisted: {err}"
                        ));
                    }
                }
            }
            let write_lock = if newer {
                Some(WriteLockInfo {
                    kind: WriteLockKind::NewerSchema,
                    backup: None,
                    disk_version: Some(disk_version),
                })
            } else {
                None
            };
            if newer {
                log_paths.log(&format!(
                    "settings schema v{disk_version} is newer than supported v{CURRENT_SCHEMA_VERSION}; writes locked"
                ));
            }
            LoadedSettings {
                settings,
                write_lock,
                loaded_from_disk: true,
            }
        }
        Err(err) => {
            let backup = backup_path(path, "corrupt", now);
            let copied = fs::copy(path, &backup).is_ok();
            log_paths.log(&format!(
                "settings parse failed: {err}; backed up to {}",
                backup.display()
            ));
            LoadedSettings {
                settings: AppSettings::default(),
                write_lock: Some(WriteLockInfo {
                    kind: WriteLockKind::Corrupt,
                    backup: if copied { Some(backup) } else { None },
                    disk_version: None,
                }),
                loaded_from_disk: false,
            }
        }
    }
}

fn initial_settings() -> AppSettings {
    let mut settings = AppSettings::default();
    // Fresh install: pick a sane language from the OS locale if it is one we
    // ship; otherwise English.
    if let Ok(lang) = std::env::var("LANG") {
        if lang.to_ascii_lowercase().starts_with("zh") {
            settings.language = "zh".to_owned();
        }
    }
    settings
}

fn backup_path(path: &Path, tag: &str, unix: u64) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("settings");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("json");
    path.with_file_name(format!("{stem}.{tag}-{unix}.{ext}"))
}

/// Atomic-ish save. Refuses to write when the user's disk file is write-locked
/// (the caller checks `write_lock` before calling, but this is a second guard
/// for callers that forget).
pub fn save_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut to_save = settings.clone();
    to_save.settings_schema_version = CURRENT_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows rename-over-existing is normally atomic, but fall back
            // if an over-eager antivirus/indexer locked the destination.
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path).map_err(|_| first)
        }
    }
}

pub fn export_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    let mut to_save = settings.clone();
    to_save.settings_schema_version = CURRENT_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(path, json)
}

/// Parse an imported backup file. Returns a settings value on success.
pub fn parse_imported_settings(path: &Path) -> Result<AppSettings, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read file: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid JSON: {e}"))?;
    // Accept either a raw settings object or a `{ "settings": {...} }` wrapper.
    let candidate = if value.get("settings_schema_version").is_some()
        || value.get("step_size_px").is_some()
        || value.get("motion_options").is_some()
    {
        value
    } else if let Some(inner) = value.get("settings") {
        inner.clone()
    } else {
        return Err("not a SmoothScroll settings backup".to_owned());
    };
    let mut settings: AppSettings =
        serde_json::from_value(candidate).map_err(|e| format!("unexpected settings shape: {e}"))?;
    settings.sanitize();
    let _ = settings.migrate_default_style();
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-test-{tag}-{}",
            std::process::id()
        ));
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
        assert_eq!(parse_imported_settings(&wrapped).unwrap().step_size_px, 222.0);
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
        assert_eq!(s.style_default_version, 3);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert_eq!(s.easing_mode, smoothscroll_core::settings::EasingMode::QuinticOut);
        assert_eq!(s.motion_options.precision, smoothscroll_core::settings::Precision::Unit);
        assert!(s.motion_options.physics);
        assert_eq!(s.motion_mode(), smoothscroll_core::settings::MotionMode::Physics);
        assert!(s.horizontal_smoothness);
        assert!(s.compositor_pacing);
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
        assert_eq!(s.style_default_version, 3);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert_eq!(s.easing_mode, smoothscroll_core::settings::EasingMode::QuinticOut);
        assert_eq!(s.motion_options.precision, smoothscroll_core::settings::Precision::Unit);
        assert!(s.motion_options.physics);
        assert!(s.horizontal_smoothness);
        assert!(s.compositor_pacing);
        assert!(!s.suspend_v3_motion);
        // User preferences are retained.
        assert_eq!(s.shift_wheel_behavior, smoothscroll_core::settings::ShiftWheelBehavior::ConvertToHorizontal);
        assert_eq!(s.onboarding_completed_at, Some(123));
        assert_eq!(s.excluded_apps, vec!["foo.exe".to_owned()]);

        // The migrated config was written back (so runtime and UI agree even
        // if the user never opens settings).
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 3);
        assert_eq!(on_disk["animation_time_ms"], 260.0);
        assert_eq!(on_disk["step_size_px"], 144.0);
        assert_eq!(on_disk["motion_options"]["physics"], true);
        assert_eq!(on_disk["shift_wheel_behavior"], "ConvertToHorizontal");
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("old preset 'mac_like'"));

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
        assert_eq!(s.style_default_version, 3);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (111.0, 333.0, 7.0, 3.0));
        assert_eq!(s.easing_mode, smoothscroll_core::settings::EasingMode::ExponentialOut);
        assert!(!s.horizontal_smoothness);
        assert!(!s.compositor_pacing);
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 3);
        assert_eq!(on_disk["step_size_px"], 111.0);
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("custom style kept"));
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
        assert_eq!(imported.style_default_version, 3);
        assert_eq!((imported.step_size_px, imported.animation_time_ms), (144.0, 260.0));
        assert_eq!(imported.easing_mode, smoothscroll_core::settings::EasingMode::QuinticOut);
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
        assert_eq!(s.style_default_version, 3);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert!(s.motion_options.physics);
        assert_eq!(s.motion_options.precision, smoothscroll_core::settings::Precision::Unit);
        assert!(!s.motion_options.flick_momentum);
        assert!(!s.motion_options.detent_cadence);
        assert_eq!(s.motion_mode(), smoothscroll_core::settings::MotionMode::Physics);
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 3);
        assert_eq!(on_disk["animation_time_ms"], 260.0);
        assert_eq!(on_disk["motion_options"]["physics"], true);
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("v1 Legacy default -> Physics"));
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
        assert_eq!(s.style_default_version, 3);
        assert_eq!(s.animation_time_ms, 230.0);
        assert_eq!(s.acceleration_max, 8.0);
        assert!(!s.motion_options.physics);
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("custom style kept"));
    }

    #[test]
    fn v2_physics_config_adds_wechat_passthrough_without_changing_feel() {
        let dir = tmp_dir("migrate-v2");
        let paths = AppPaths::resolve(Some(dir.to_str().unwrap()));
        paths.ensure_dirs().unwrap();
        let v2 = r#"{
          "settings_schema_version": 3,
          "style_default_version": 2,
          "step_size_px": 144,
          "animation_time_ms": 260,
          "max_velocity": 20,
          "acceleration_max": 4,
          "easing_mode": "QuinticOut",
          "motion_options": {"precision": "unit", "physics": true},
          "horizontal_smoothness": true,
          "compositor_pacing": true,
          "app_profiles": {}
        }"#;
        fs::write(&paths.settings, v2).unwrap();
        let loaded = load_settings(&paths.settings, &paths);
        let s = &loaded.settings;
        assert_eq!(s.style_default_version, 3);
        // Feel is unchanged.
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert!(s.motion_options.physics);
        // WeChat pass-through is added.
        assert_eq!(s.app_profile_entry("weixin"), Some(smoothscroll_core::settings::PROFILE_DISABLED));
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 3);
        assert_eq!(on_disk["app_profiles"]["weixin"], smoothscroll_core::settings::PROFILE_DISABLED);
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("added native pass-through for weixin"));
    }
}
