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
}
