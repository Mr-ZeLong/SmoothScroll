//! Settings file I/O: load/interpret/backup, atomic writes and import parsing.

use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::{AppSettings, CURRENT_SCHEMA_VERSION};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::paths::AppPaths;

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

/// Identity of a settings file that last failed to load, used to confirm
/// persistent corruption across poll ticks without sleeping or backing up a
/// half-written file on first sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PollFailureKey {
    modified: Option<SystemTime>,
    len: u64,
}

static POLL_FAILURES: LazyLock<Mutex<HashMap<PathBuf, PollFailureKey>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Remember that `path` failed to load at its current `(mtime, len)`. Returns
/// `true` only when the same unchanged file already failed on an earlier poll
/// tick, i.e. corruption is confirmed and a backup may be written. A changed
/// file or a successful load resets the remembered failure.
fn poll_failure_confirmed(path: &Path) -> bool {
    let Some(key) = fs::metadata(path).ok().map(|meta| PollFailureKey {
        modified: meta.modified().ok(),
        len: meta.len(),
    }) else {
        clear_poll_failure(path);
        return false;
    };
    let mut failures = POLL_FAILURES.lock().unwrap_or_else(|p| p.into_inner());
    if failures.get(path) == Some(&key) {
        failures.remove(path);
        true
    } else {
        failures.insert(path.to_path_buf(), key);
        false
    }
}

fn clear_poll_failure(path: &Path) {
    POLL_FAILURES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(path);
}

/// Reload settings while the runtime/UI is polling the file.
///
/// This path never sleeps, retries reads, or writes a backup on the first bad
/// sighting (so a half-written or still-being-flushed file cannot cause backup
/// churn or a spurious write-lock). Missing files, transient read errors and
/// first parse/non-UTF8 failures return `None`: callers keep their current
/// in-memory settings and retry on the next poll tick instead of adopting
/// fresh defaults or latching a corrupt write-lock.
///
/// If a later tick sees the same unchanged file (`mtime` + length) still
/// unparsable, corruption is confirmed: one backup is written and the
/// backed-up corrupt-lock result is returned so the UI can surface recovery.
/// Non-UTF8 payloads follow the same two-tick rule. Startup
/// [`load_settings`] keeps its bounded read retries and immediate backup.
pub fn load_settings_for_poll(path: &Path, log_paths: &AppPaths) -> Option<LoadedSettings> {
    let now = unix_now();
    match read_settings_text_once(path) {
        Ok(Some(text)) => match serde_json::from_str::<AppSettings>(&text) {
            Ok(settings) => {
                clear_poll_failure(path);
                Some(interpret_parsed(path, Ok(settings), log_paths, now))
            }
            Err(err) => {
                if !poll_failure_confirmed(path) {
                    return None;
                }
                Some(interpret_parsed(path, Err(err), log_paths, now))
            }
        },
        Ok(None) => {
            clear_poll_failure(path);
            None
        }
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            if !poll_failure_confirmed(path) {
                return None;
            }
            Some(corrupt_result(
                path,
                log_paths,
                now,
                "corrupt",
                &format!("settings parse failed: {err}"),
            ))
        }
        // Transient sharing/access race: keep current state, retry next poll.
        Err(_) => None,
    }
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

/// Single non-blocking read for the poll path. `Ok(None)` means missing;
/// non-UTF8 and sharing/access errors are returned as `Err` to the caller.
fn read_settings_text_once(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn interpret_settings_text(
    path: &Path,
    text: &str,
    log_paths: &AppPaths,
    now: u64,
) -> LoadedSettings {
    interpret_parsed(
        path,
        serde_json::from_str::<AppSettings>(text),
        log_paths,
        now,
    )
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
                        None => log_paths
                            .log("default style migration: custom style kept, marker updated"),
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
    let base = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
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
