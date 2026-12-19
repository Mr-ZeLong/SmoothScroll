//! Configuration paths, settings loading/saving, write-lock detection and a
//! small local logger. Preserves the Tauri app's on-disk layout:
//! `%APPDATA%\SmoothScroll\SmoothScroll\config\{settings,stats}.json`.

use serde::{Deserialize, Serialize};
use smoothscroll_core::settings::{AppSettings, CURRENT_SCHEMA_VERSION};
use smoothscroll_platform as platform;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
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
    /// Random per-runtime token read by second instances / the UI child so
    /// tray activation and quit messages carry the matching cookie.
    pub runtime_cookie: PathBuf,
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
            runtime_cookie: config_dir.join("runtime-cookie"),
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
            | "runtime-cookie"
            | "settings.lock"
    ) {
        return false;
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    same_directory(parent, config_dir)
}

/// Generate a random-looking runtime cookie without a rand dependency: mix
/// wall-clock nanos, PID and stack/heap addresses with splitmix64. Never 0
/// (cookie 0 means "legacy uncookied tray").
pub fn generate_runtime_cookie() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let stack_addr = &nanos as *const u64 as u64;
    let heap = Box::new(0u8);
    let heap_addr = &*heap as *const u8 as u64;
    let mut z = nanos
        ^ pid.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ stack_addr.rotate_left(17)
        ^ heap_addr.rotate_left(31)
        ^ 0xD1B5_4A32_D192_ED03;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    if z == 0 {
        1
    } else {
        z
    }
}

/// Write the runtime cookie atomically (`runtime-cookie`, 16 hex digits).
pub fn write_runtime_cookie(paths: &AppPaths, cookie: u64) -> io::Result<()> {
    write_file_atomic(&paths.runtime_cookie, format!("{cookie:016x}\n").as_bytes())
}

/// Read the runtime cookie; `None` when missing/unparsable so callers can fall
/// back to legacy zero-cookie signalling.
pub fn read_runtime_cookie(paths: &AppPaths) -> Option<u64> {
    let text = fs::read_to_string(&paths.runtime_cookie).ok()?;
    u64::from_str_radix(text.trim(), 16).ok()
}

/// Remove the runtime cookie file at shutdown (best effort).
pub fn remove_runtime_cookie(paths: &AppPaths) {
    let _ = fs::remove_file(&paths.runtime_cookie);
}

/// Stable name of the cross-process settings mutex for `config_dir`. Both the
/// tray runtime and the on-demand UI child compute the same name, so only one
/// process at a time read-modify-writes `settings.json`.
pub fn settings_lock_name(config_dir: &Path) -> String {
    format!(
        "Local\\SmoothScrollSettings_{}",
        instance_hash_hex(config_dir)
    )
}

/// Stable per-config-dir instance key: suffix for the tray host window class
/// (`SmoothScrollTrayHostNative_<key>`), so two runtimes using different config
/// dirs do not signal/target each other's tray host.
pub fn tray_instance_key(config_dir: &Path) -> String {
    instance_hash_hex(config_dir)
}

fn instance_hash_hex(config_dir: &Path) -> String {
    let norm = normalize_path(config_dir)
        .to_string_lossy()
        .to_ascii_lowercase();
    // FNV-1a 64-bit: deterministic across processes and Rust versions.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in norm.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// How long the default settings lock wait lasts for startup/cleanup saves
/// (bounded so a stuck holder cannot hang the runtime forever). Frame-thread
/// and toggle saves use shorter explicit timeouts via
/// [`SettingsLock::acquire_timeout`] / [`update_settings_timeout`].
pub const SETTINGS_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Guard holding the cross-process settings lock.
///
/// Primary mechanism: a named Win32 mutex ([`settings_lock_name`]) owned by
/// the platform layer. If the mutex cannot be created (exotic conditions), or
/// when the caller explicitly asks for the fallback, an exclusive byte-range
/// lock is taken on `<config_dir>/settings.lock` through the platform layer.
/// The lock file is a stable, never-deleted sentinel so waiters cannot end up
/// locking separate unlinked inodes. Both guards release on drop.
#[allow(dead_code)] // the guard field is held for ownership; platform guards release on drop
pub struct SettingsLock {
    inner: SettingsLockInner,
}

#[allow(dead_code)] // guards release through their own `Drop`; held for ownership only
enum SettingsLockInner {
    Mutex(platform::NamedMutex),
    File(platform::FileLock),
}

impl SettingsLock {
    /// Acquire the settings lock for `config_dir` with the default bounded
    /// wait (5 s): named mutex first, falling back to the exclusive
    /// `settings.lock` file lock if the mutex cannot be created.
    pub fn acquire(config_dir: &Path) -> Option<Self> {
        Self::acquire_timeout(config_dir, SETTINGS_LOCK_TIMEOUT)
    }

    /// Acquire the settings lock with an explicit bounded wait. Returns `None`
    /// when the named mutex is held past `timeout` (never bypassed through a
    /// different lock the holder does not own) or when both mechanisms fail.
    pub fn acquire_timeout(config_dir: &Path, timeout: Duration) -> Option<Self> {
        let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        match platform::acquire_named_mutex(&settings_lock_name(config_dir), timeout_ms) {
            platform::NamedMutexLock::Acquired(mutex) => Some(Self {
                inner: SettingsLockInner::Mutex(mutex),
            }),
            // Mutex creation itself failed (exotic conditions): use the file lock.
            platform::NamedMutexLock::Unavailable => {
                Self::acquire_file_lock_timeout(config_dir, timeout)
            }
            // The named mutex exists but is held too long/errored: do NOT
            // bypass it via a different lock the holder does not own.
            platform::NamedMutexLock::TimedOut => None,
        }
    }

    /// Fallback (and direct-test) path: exclusive lock on
    /// `<config_dir>/settings.lock` with the default bounded timeout. Used by
    /// the concurrency tests (and available as an explicit fallback entry).
    #[allow(dead_code)]
    pub fn acquire_file_lock(config_dir: &Path) -> Option<Self> {
        Self::acquire_file_lock_timeout(config_dir, SETTINGS_LOCK_TIMEOUT)
    }

    /// Exclusive `settings.lock` acquisition with an explicit timeout; the
    /// platform layer retries until `timeout` expires and releases on drop.
    pub fn acquire_file_lock_timeout(config_dir: &Path, timeout: Duration) -> Option<Self> {
        let lock_path = config_dir.join("settings.lock");
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        platform::acquire_file_lock(&lock_path, timeout).map(|lock| Self {
            inner: SettingsLockInner::File(lock),
        })
    }
}

/// Merge a UI edit (`base` → `edited`) onto the latest settings read from disk.
/// Fields the UI did not change keep `latest` (e.g. the runtime's `enabled`
/// toggle); fields the UI changed are applied. Implemented over JSON values so
/// nested structs, maps and unknown `extra` fields survive; arrays/scalars the
/// UI changed replace the latest value.
pub fn merge_settings_diff(
    base: &AppSettings,
    edited: &AppSettings,
    latest: &AppSettings,
) -> AppSettings {
    let (Ok(base_v), Ok(edited_v), Ok(latest_v)) = (
        serde_json::to_value(base),
        serde_json::to_value(edited),
        serde_json::to_value(latest),
    ) else {
        return edited.clone();
    };
    let merged_v = merge_json_diff(&base_v, &edited_v, &latest_v);
    let mut merged: AppSettings =
        serde_json::from_value(merged_v).unwrap_or_else(|_| edited.clone());
    merged.sanitize();
    merged
}

fn merge_json_diff(
    base: &serde_json::Value,
    edited: &serde_json::Value,
    latest: &serde_json::Value,
) -> serde_json::Value {
    use serde_json::Value;
    if base == edited {
        return latest.clone();
    }
    match (base, edited, latest) {
        (Value::Object(b), Value::Object(e), Value::Object(l)) => {
            let mut out = l.clone();
            for (key, edited_value) in e {
                match b.get(key) {
                    Some(base_value) => {
                        let latest_value = l.get(key).unwrap_or(&Value::Null);
                        out.insert(
                            key.clone(),
                            merge_json_diff(base_value, edited_value, latest_value),
                        );
                    }
                    // New key added by the UI.
                    None => {
                        out.insert(key.clone(), edited_value.clone());
                    }
                }
            }
            // Keys the UI deleted (present in base, absent in edited).
            for key in b.keys() {
                if !e.contains_key(key) {
                    out.remove(key);
                }
            }
            Value::Object(out)
        }
        // Arrays, scalars or type changes: the UI's changed value wins.
        _ => edited.clone(),
    }
}

/// Result of a merged read-modify-write of `settings.json`.
#[derive(Debug)]
pub enum SettingsSaveOutcome {
    Saved {
        settings: AppSettings,
        mtime: Option<SystemTime>,
    },
    WriteLocked {
        write_lock: Option<WriteLockInfo>,
    },
}

/// Serialize a read-modify-write of `settings.json` under the cross-process
/// settings lock: reload the latest disk settings, apply `update` to them,
/// sanitize and atomically save. Returns `WriteLocked` without writing when the
/// on-disk file is newer-schema or corrupt. A missing file falls back to
/// `fallback` (fresh install); a busy settings lock or a transiently unreadable
/// existing file returns `WouldBlock` so the caller retries instead of
/// clobbering it. Uses the default 5 s lock wait for startup/cleanup paths.
pub fn update_settings<F>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
{
    update_settings_with(paths, fallback, update, SettingsLock::acquire)
}

/// Like [`update_settings`] but with a short explicit lock wait. Used on the
/// UI frame thread and the runtime toggle loop, where a held lock should fail
/// fast (`WouldBlock`) so the caller's pending/dirty retry or save backoff can
/// handle it instead of stalling the frame/runtime loop.
pub fn update_settings_timeout<F>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
    timeout: Duration,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
{
    update_settings_with(paths, fallback, update, move |dir: &Path| {
        SettingsLock::acquire_timeout(dir, timeout)
    })
}

/// Shared implementation behind [`update_settings`], taking the lock-acquire
/// function explicitly so tests can exercise the file-lock fallback path
/// (`SettingsLock::acquire_file_lock`) directly. If the lock cannot be
/// acquired within its timeout the call returns `WouldBlock` without reading
/// or writing settings, so callers retry rather than writing unlocked.
fn update_settings_with<F, A>(
    paths: &AppPaths,
    fallback: &AppSettings,
    update: F,
    acquire_lock: A,
) -> io::Result<SettingsSaveOutcome>
where
    F: FnOnce(&mut AppSettings),
    A: FnOnce(&Path) -> Option<SettingsLock>,
{
    let Some(_guard) = acquire_lock(&paths.config_dir) else {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "settings lock busy; retrying",
        ));
    };
    let latest = match load_settings_for_poll(&paths.settings, paths) {
        Some(loaded) => {
            if let Some(write_lock) = loaded.write_lock {
                return Ok(SettingsSaveOutcome::WriteLocked {
                    write_lock: Some(write_lock),
                });
            }
            loaded.settings
        }
        None if !paths.settings.exists() => fallback.clone(),
        None => {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "settings file is temporarily unreadable",
            ));
        }
    };
    let mut merged = latest;
    update(&mut merged);
    merged.sanitize();
    save_settings(&paths.settings, &merged)?;
    let mtime = fs::metadata(&paths.settings)
        .ok()
        .and_then(|m| m.modified().ok());
    Ok(SettingsSaveOutcome::Saved {
        settings: merged,
        mtime,
    })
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
        let dir =
            std::env::temp_dir().join(format!("smoothscroll-test-{tag}-{}", std::process::id()));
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
            SettingsLock::acquire_file_lock_timeout(&probe_dir, Duration::from_millis(150))
                .is_some()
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
}
