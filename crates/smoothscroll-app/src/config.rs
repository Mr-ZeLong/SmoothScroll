//! Configuration paths, settings loading/saving, write-lock detection and a
//! small local logger. Preserves the Tauri app's on-disk layout:
//! `%APPDATA%\SmoothScroll\SmoothScroll\config\{settings,stats}.json`.

use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::{AppSettings, CURRENT_SCHEMA_VERSION};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Rotate the runtime log once it reaches this size; keep the last
/// [`LOG_ROTATIONS`] generations as `smoothscroll.log.1` … `.3`.
pub(crate) const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const LOG_ROTATIONS: u32 = 3;

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub settings: PathBuf,
    pub stats: PathBuf,
    /// One-shot request written by the UI child and consumed by the runtime
    /// (currently only "reset today's stats").
    pub stats_reset_request: PathBuf,
    /// Cross-process UI request written by the runtime when a UI child is
    /// already open (second launch / tray activation).
    pub ui_request: PathBuf,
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
            stats_reset_request: config_dir.join("stats-reset.request"),
            ui_request: config_dir.join("ui-request.json"),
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
        let _ = append_log_line(&self.log_file, &line);
    }
}

/// Append one already-formatted line to `path`, rotating by size first.
///
/// The runtime and the on-demand UI child both append to the same
/// `smoothscroll.log`; rotation is best-effort (rename failures are ignored and
/// the line is appended to the current file), so a concurrent rotation can at
/// worst drop one older generation, never the live line.
pub fn append_log_line(path: &Path, line: &str) -> io::Result<()> {
    append_log_line_rotating(path, line, LOG_MAX_BYTES, LOG_ROTATIONS)
}

fn append_log_line_rotating(path: &Path, line: &str, max_bytes: u64, keep: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    rotate_log_if_needed(path, max_bytes, keep);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(line.as_bytes())
}

fn rotate_log_if_needed(path: &Path, max_bytes: u64, keep: u32) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if max_bytes == 0 || meta.len() < max_bytes {
        return;
    }
    if keep == 0 {
        let _ = fs::remove_file(path);
        return;
    }
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let backup = |i: u32| path.with_file_name(format!("{file_name}.{i}"));
    let _ = fs::remove_file(backup(keep));
    for i in (1..keep).rev() {
        let _ = fs::rename(backup(i), backup(i + 1));
    }
    let _ = fs::rename(path, backup(1));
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
    let now = unix_now();
    match read_settings_text(path) {
        Ok(Some(text)) => interpret_settings_text(path, &text, log_paths, now),
        Ok(None) => LoadedSettings {
            settings: initial_settings(),
            write_lock: None,
            loaded_from_disk: false,
        },
        Err(err) => corrupt_result(
            path,
            log_paths,
            now,
            "unreadable",
            &format!("failed to read {} after retries: {err}", path.display()),
        ),
    }
}

/// Reload settings while the runtime/UI is polling the file. Returns `None`
/// when the file is missing or still unreadable after retries (e.g. a
/// concurrent replacement/AV lock): callers keep their current in-memory
/// settings and retry on the next poll instead of adopting fresh defaults or
/// latching a corrupt write-lock. A parse error is retried once after a short
/// delay (an external editor may be rewriting the file in place), then still
/// returns the backed-up corrupt-lock result so the UI can surface recovery.
/// Non-UTF8 payloads are treated as corrupt immediately.
pub fn load_settings_for_poll(path: &Path, log_paths: &AppPaths) -> Option<LoadedSettings> {
    const PARTIAL_WRITE_RETRY_MS: u64 = 40;
    let now = unix_now();
    let mut last_parse_err = None;
    for attempt in 0..2 {
        match read_settings_text(path) {
            Ok(Some(text)) => match serde_json::from_str::<AppSettings>(&text) {
                Ok(settings) => return Some(interpret_parsed(path, Ok(settings), log_paths, now)),
                Err(err) => {
                    last_parse_err = Some(err);
                    if attempt == 0 {
                        std::thread::sleep(Duration::from_millis(PARTIAL_WRITE_RETRY_MS));
                    }
                }
            },
            Ok(None) => return None,
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                // Non-UTF8 bytes: not transient, treat as corrupt right away.
                return Some(corrupt_result(
                    path,
                    log_paths,
                    now,
                    "corrupt",
                    &format!("settings parse failed: {err}"),
                ));
            }
            // Transient sharing/access race: keep current state, retry next poll.
            Err(_) => return None,
        }
    }
    let err = last_parse_err?;
    Some(interpret_parsed(path, Err(err), log_paths, now))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Read the settings file, retrying a few times on transient Windows sharing /
/// antivirus / rename races. `Ok(None)` means the file does not exist.
fn read_settings_text(path: &Path) -> io::Result<Option<String>> {
    const RETRY_DELAYS_MS: [u64; 4] = [0, 5, 20, 50];
    let mut last_err = None;
    for delay_ms in RETRY_DELAYS_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::read_to_string(path) {
            Ok(text) => return Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            // A non-UTF8 payload is not transient; do not burn retries on it.
            Err(err) if err.kind() == io::ErrorKind::InvalidData => return Err(err),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "settings read failed")))
}

fn interpret_settings_text(
    path: &Path,
    text: &str,
    log_paths: &AppPaths,
    now: u64,
) -> LoadedSettings {
    interpret_parsed(path, serde_json::from_str::<AppSettings>(text), log_paths, now)
}

fn interpret_parsed(
    path: &Path,
    parsed: Result<AppSettings, serde_json::Error>,
    log_paths: &AppPaths,
    now: u64,
) -> LoadedSettings {
    match parsed {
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
                        None if migration.removed_passthrough_apps => log_paths.log(
                            "default migration: removed WeChat pass-through (reverted to Physics)",
                        ),
                        None => log_paths.log(
                            "default style migration: custom style kept, marker updated",
                        ),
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
        Err(err) => corrupt_result(
            path,
            log_paths,
            now,
            "corrupt",
            &format!("settings parse failed: {err}"),
        ),
    }
}

/// Backup the unreadable/corrupt file (best effort) and return the
/// defaults-plus-write-lock result shared by load and poll paths.
fn corrupt_result(
    path: &Path,
    log_paths: &AppPaths,
    now: u64,
    tag: &str,
    detail: &str,
) -> LoadedSettings {
    let backup = backup_path(path, tag, now);
    let copied = fs::copy(path, &backup).is_ok();
    log_paths.log(&format!("{detail}; backed up to {}", backup.display()));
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

/// Backoff before retrying a failed settings save: 0.5 s, 1 s, 2 s, 4 s, then
/// capped at 8 s. Shared by the tray runtime and the UI child so transient
/// antivirus/indexer locks recover quickly without hot-looping.
pub fn save_retry_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(4);
    let ms = 500u64.saturating_mul(1u64 << shift);
    Duration::from_millis(ms.min(8_000))
}

const RENAME_RETRY_DELAYS_MS: [u64; 4] = [0, 10, 30, 80];

fn unique_tmp_path(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    path.with_file_name(format!(".{base}.tmp-{pid}-{nanos:x}-{seq:x}"))
}

/// Atomically replace `path` with `bytes`: write a uniquely named sibling temp
/// file, then rename it over the destination, retrying transient Windows
/// sharing/antivirus failures. The live destination is **never removed**: if
/// every rename attempt fails the previous file stays intact and the temp file
/// is cleaned up. Readers therefore always see either the old or the new file.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = unique_tmp_path(path);
    let write_res = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.flush()
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    let mut last_err = None;
    for delay_ms in RENAME_RETRY_DELAYS_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "atomic rename failed")))
}

/// Save settings atomically (see [`write_file_atomic`]). The caller checks
/// `write_lock` before calling; the destination is never deleted on failure.
pub fn save_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    let mut to_save = settings.clone();
    to_save.settings_schema_version = CURRENT_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_atomic(path, json.as_bytes())
}

pub fn export_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    let mut to_save = settings.clone();
    to_save.settings_schema_version = CURRENT_SCHEMA_VERSION;
    let json = serde_json::to_string_pretty(&to_save)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_atomic(path, json.as_bytes())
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
    if settings.settings_schema_version > CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "settings schema v{} is newer than supported v{}; refusing to import",
            settings.settings_schema_version, CURRENT_SCHEMA_VERSION
        ));
    }
    settings.sanitize();
    let _ = settings.migrate_default_style();
    Ok(settings)
}

/// True when `config_dir` is not the default `%APPDATA%\SmoothScroll\...\config`
/// directory. Used to keep portable/scratch runs (`--config-dir`) from touching
/// the production `HKCU\...\Run` autostart entry.
pub fn is_custom_config_dir(config_dir: &Path) -> bool {
    !same_directory(config_dir, &default_config_dir())
}

/// True when `path` points at a live config/state file inside `config_dir`;
/// backup export must refuse to overwrite these.
pub fn is_live_config_target(path: &Path, config_dir: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lname = name.to_ascii_lowercase();
    if !matches!(
        lname.as_str(),
        "settings.json"
            | "stats.json"
            | "ui-runtime.json"
            | "stats-reset.request"
            | "ui-request.json"
    ) {
        return false;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    same_directory(parent, config_dir)
}

/// Compare two directories after canonicalization when possible, falling back
/// to a lexical normalization (useful for paths that do not exist yet).
pub fn same_directory(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    normalize_path(a) == normalize_path(b)
}

fn normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    #[cfg(windows)]
    {
        PathBuf::from(out.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        out
    }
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
        assert_eq!(s.style_default_version, 4);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert_eq!(s.easing_mode, smoothscroll_core::settings::EasingMode::QuinticOut);
        assert_eq!(s.motion_options.precision, smoothscroll_core::settings::Precision::Unit);
        assert!(s.motion_options.physics);
        assert_eq!(s.motion_mode(), smoothscroll_core::settings::MotionMode::Physics);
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
        assert_eq!(s.style_default_version, 4);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (111.0, 333.0, 7.0, 3.0));
        assert_eq!(s.easing_mode, smoothscroll_core::settings::EasingMode::ExponentialOut);
        assert!(!s.horizontal_smoothness);
        assert!(!s.compositor_pacing);
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 4);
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
        assert_eq!(imported.style_default_version, 4);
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
        assert_eq!(s.style_default_version, 4);
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert!(s.motion_options.physics);
        assert_eq!(s.motion_options.precision, smoothscroll_core::settings::Precision::Unit);
        assert!(!s.motion_options.flick_momentum);
        assert!(!s.motion_options.detent_cadence);
        assert_eq!(s.motion_mode(), smoothscroll_core::settings::MotionMode::Physics);
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 4);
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
        assert_eq!(s.style_default_version, 4);
        assert_eq!(s.animation_time_ms, 230.0);
        assert_eq!(s.acceleration_max, 8.0);
        assert!(!s.motion_options.physics);
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("custom style kept"));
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
        assert_eq!((s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max), (144.0, 260.0, 20.0, 4.0));
        assert!(s.motion_options.physics);
        // The default pass-through binding is removed; WeChat is back on Physics.
        assert!(s.app_profile_entry("weixin").is_none());
        assert!(s.app_profiles.is_empty());
        let on_disk: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(on_disk["style_default_version"], 4);
        assert_eq!(on_disk["app_profiles"], serde_json::json!({}));
        assert!(fs::read_to_string(&paths.log_file).unwrap().contains("removed WeChat pass-through"));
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
        assert!(err.contains("newer than supported"), "unexpected error: {err}");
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
        assert_eq!(parse_imported_settings(&current).unwrap().step_size_px, 150.0);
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
        assert!(marker.exists(), "destination contents were removed on failed save");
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
        assert!(!is_live_config_target(
            &other.join("settings.json"),
            &dir
        ));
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
        fs::write(&paths.settings, "{ not valid json").unwrap();
        let corrupt = load_settings_for_poll(&paths.settings, &paths).expect("corrupt poll");
        assert_eq!(corrupt.write_lock.unwrap().kind, WriteLockKind::Corrupt);
        // Non-UTF8 payloads are corrupt (backed up + locked), not skipped.
        fs::write(&paths.settings, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let binary = load_settings_for_poll(&paths.settings, &paths).expect("non-utf8 poll");
        let lock = binary.write_lock.expect("non-utf8 corrupt lock");
        assert_eq!(lock.kind, WriteLockKind::Corrupt);
        assert!(lock.backup.as_ref().is_some_and(|p| p.exists()));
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
}
