//! Config-directory layout, path normalization and per-config-dir instance keys
//! (settings mutex name, tray instance key, named wake events).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::logging::{log_async, log_line};

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub settings: PathBuf,
    /// Cross-process UI request written by the runtime when a UI child is
    /// already open (second launch / tray activation).
    pub ui_request: PathBuf,
    /// Random per-runtime token read by second instances / the UI child so
    /// tray activation and quit messages carry the matching cookie.
    pub runtime_cookie: PathBuf,
    /// One-shot request written by a second launch and consumed by the running
    /// runtime (it carries the second launch's `--tab`/`--tray-panel`/
    /// `--topmost`/`--no-auto-close`/`--scroll` flags; see `SecondInstanceRequest`).
    pub second_instance_request: PathBuf,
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
            ui_request: config_dir.join("ui-request.json"),
            runtime_cookie: config_dir.join("runtime-cookie"),
            second_instance_request: config_dir.join("second-instance.json"),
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

    /// Best-effort log line with the unified unix-millisecond timestamp (the
    /// same base/format as `Shared::log`, the async worker's drop marker and
    /// the fallback startup-error log).
    ///
    /// Enqueued to the background batch writer ([`log_async`]): callers never
    /// touch the filesystem; normal exits call [`super::logging::flush_log`] so
    /// queued lines are persisted. Lines appear within ~100 ms (or on flush).
    pub fn log(&self, message: &str) {
        log_async(&self.log_file, &log_line(message));
    }
}

pub fn default_config_dir() -> PathBuf {
    default_config_dir_with(|key| std::env::var(key).ok(), &std::env::temp_dir())
}

/// Pure resolution of the default config directory from an environment
/// lookup (`APPDATA`/`LOCALAPPDATA`/`TEMP`/`TMP`) and a temp-dir fallback.
///
/// * `%APPDATA%\SmoothScroll\SmoothScroll\config` — the historical layout,
///   unchanged whenever `APPDATA` is usable.
/// * `%LOCALAPPDATA%\SmoothScroll\SmoothScroll\config` when `APPDATA` is
///   unset/empty (service, sandbox or odd launcher).
/// * `%TEMP%\SmoothScroll\config` (then `%TMP%`) before ever considering a
///   cwd-relative path: autostart launches with an arbitrary working directory
///   (e.g. `C:\Windows\System32`), so a cwd-relative `config` is unwritable and
///   would fail silently.
/// * `temp_fallback\SmoothScroll\config` as the last resort (never cwd).
pub fn default_config_dir_with(
    env: impl Fn(&str) -> Option<String>,
    temp_fallback: &Path,
) -> PathBuf {
    let non_empty = |key: &str| env(key).filter(|value| !value.trim().is_empty());
    if let Some(appdata) = non_empty("APPDATA") {
        return PathBuf::from(appdata)
            .join("SmoothScroll")
            .join("SmoothScroll")
            .join("config");
    }
    if let Some(local_appdata) = non_empty("LOCALAPPDATA") {
        return PathBuf::from(local_appdata)
            .join("SmoothScroll")
            .join("SmoothScroll")
            .join("config");
    }
    if let Some(temp) = non_empty("TEMP").or_else(|| non_empty("TMP")) {
        return PathBuf::from(temp).join("SmoothScroll").join("config");
    }
    temp_fallback.join("SmoothScroll").join("config")
}
/// True when `config_dir` is not the default `%APPDATA%\SmoothScroll\...\config`
/// directory. Used to keep portable/scratch runs (`--config-dir`) from touching
/// the production `HKCU\...\Run` autostart entry.
pub fn is_custom_config_dir(config_dir: &Path) -> bool {
    !same_directory(config_dir, &default_config_dir())
}

/// Filename of the fallback startup-error log written under the OS temp
/// directory when the configured config/log directory is unusable (so even a
/// windowless release build leaves a diagnosable trace somewhere writable).
pub const FALLBACK_STARTUP_LOG_NAME: &str = "SmoothScroll-startup-error.log";

/// Path of the fallback startup-error log inside `temp_dir`.
pub fn fallback_startup_log_path(temp_dir: &Path) -> PathBuf {
    temp_dir.join(FALLBACK_STARTUP_LOG_NAME)
}

/// Append one timestamped line to the fallback startup-error log in `temp_dir`
/// using only `std` (the config-dir logger may be unusable; best effort).
pub fn write_fallback_startup_line(temp_dir: &Path, message: &str) -> io::Result<()> {
    use std::io::Write;
    let path = fallback_startup_log_path(temp_dir);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(log_line(message).as_bytes())?;
    file.flush()
}

/// Report a startup failure that could not be logged in the config dir:
/// `eprintln` (visible from a console) plus a timestamped line in
/// `%TEMP%\SmoothScroll-startup-error.log` (diagnosable without a console).
pub fn report_startup_error(paths: &AppPaths, message: &str) {
    eprintln!("SmoothScroll: {message}");
    let detail = format!("{message} (config_dir={})", paths.config_dir.display());
    if let Err(err) = write_fallback_startup_line(&std::env::temp_dir(), &detail) {
        eprintln!("SmoothScroll: could not write fallback startup-error log: {err}");
    }
}

/// True for a Windows drive-relative path such as `C:foo` or `C:` (drive
/// prefix without a root). `Path::is_absolute()` is false for these and
/// resolving them against the process cwd makes the instance hash depend on
/// the per-drive current directory; `--config-dir` rejects them explicitly.
pub fn is_drive_relative_config_dir(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\' | b'/'))
}

/// Reserved live state/control file names directly inside the config dir.
/// Backup export must never overwrite these: `quit-request`/`ui-request.json`
/// are one-shot signals whose content is interpreted by the runtime, and
/// `second-instance.json` triggers a forwarded UI open.
const LIVE_CONFIG_NAMES: &[&str] = &[
    "settings.json",
    "ui-runtime.json",
    "ui-request.json",
    "runtime-cookie",
    "settings.lock",
    "quit-request",
    "second-instance.json",
    "shutting-down",
];

/// File name of the one-shot "this runtime is in shutdown cleanup" marker.
///
/// Written at the start of the runtime's `cleanup` and removed by the next
/// runtime only after it has acquired the single-instance mutex. A second
/// launch that finds the marker while the mutex is still held waits (bounded)
/// for the dying runtime to release it and then starts its own runtime instead
/// of writing a request to an instance that is no longer polling (audit P2-8).
pub const SHUTTING_DOWN_FILE: &str = "shutting-down";

/// Path of the shutdown-cleanup marker inside `config_dir`.
pub fn shutting_down_marker_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SHUTTING_DOWN_FILE)
}

/// True while a runtime has announced shutdown cleanup for `config_dir`.
/// Presence is the signal; the content is the owner cookie (diagnostics).
pub fn is_shutting_down(config_dir: &Path) -> bool {
    shutting_down_marker_path(config_dir).is_file()
}

/// Write the shutdown marker. Deliberately a plain `fs::write` (no temp file,
/// no rename, no fsync): only the file's existence is the signal, its content
/// (`<cookie hex>`) is diagnostics, and this runs as the very first action of
/// shutdown cleanup where the shortest possible latency matters (a second
/// launch in the gap before the marker exists would still forward to the dying
/// runtime). A partial write still leaves the marker file present.
pub fn write_shutting_down_marker(config_dir: &Path, cookie: u64) -> std::io::Result<()> {
    std::fs::write(
        shutting_down_marker_path(config_dir),
        format!("{cookie:016x}\n"),
    )
}

/// Remove the shutdown marker (best effort). Called by a runtime after it has
/// acquired the single-instance mutex (a marker left by a prior runtime is
/// stale at that point), and by tests.
pub fn remove_shutting_down_marker(config_dir: &Path) {
    let _ = std::fs::remove_file(shutting_down_marker_path(config_dir));
}

/// True when `path` points at a live config/state file inside `config_dir`;
/// backup export must refuse to overwrite these. Covers the reserved root
/// files above, the parent-liveness lock sentinels (`runtime-parent-*.lock`)
/// and every file inside `<config_dir>/logs/` (live `smoothscroll.log`/
/// `panic.log` and their rotated generations).
pub fn is_live_config_target(path: &Path, config_dir: &Path) -> bool {
    // Resolve existing targets through the filesystem first: this catches 8.3
    // short names, symlinks/junctions and trailing-dot/space aliases that
    // Win32 normalizes to the live file but a lexical check on the caller's
    // spelling would miss.
    let resolved = fs::canonicalize(path).ok();
    let candidate = resolved.as_deref().unwrap_or(path);
    // Anything directly inside `<config_dir>/logs/` is a live log/rotated log.
    if let Some(parent) = candidate.parent().filter(|p| !p.as_os_str().is_empty()) {
        if same_directory(parent, &config_dir.join("logs")) {
            return true;
        }
    }
    let Some(name) = candidate.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // Win32 strips trailing dots/spaces from path components outside the
    // `\\?\` namespace (`settings.json.` opens `settings.json`); normalize the
    // same way before matching the reserved live-state names.
    let lname = name.trim_end_matches([' ', '.']).to_ascii_lowercase();
    let reserved = LIVE_CONFIG_NAMES.contains(&lname.as_str());
    let parent_lock = is_parent_runtime_lock_name(&lname);
    // Atomically-claimed one-shot request copies (rename → read → remove).
    let processing = lname.starts_with("ui-request.json.processing-")
        || lname.starts_with("second-instance.json.processing-");
    if !reserved && !parent_lock && !processing {
        return false;
    }
    let parent = candidate
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    same_directory(parent, config_dir)
}

/// Name of the runtime's parent-liveness lock sentinel in the config dir.
///
/// The runtime holds an exclusive byte-range lock on this file (via
/// `platform::acquire_file_lock`) for its whole lifetime; the UI child's
/// parent watchdog tries to acquire it on each tick. While it is held the
/// original runtime process is alive even if `--parent-pid` was reused by an
/// unrelated process; once it is free (parent crash/kill) the watchdog closes
/// the child. Keyed by the per-launch runtime cookie so a new runtime instance
/// does not inherit the old runtime's liveness signal.
pub fn parent_runtime_lock_name(cookie: u64) -> String {
    format!("runtime-parent-{cookie:016x}.lock")
}

/// True for a `runtime-parent-<cookie>.lock` sentinel name.
pub fn is_parent_runtime_lock_name(name: &str) -> bool {
    name.starts_with("runtime-parent-") && name.ends_with(".lock")
}

/// Sweep orphan files that no live process can still need from `config_dir`
/// (direct children only):
///
/// * atomic-write temp files (`.*.tmp-*`) older than `max_age` (a crash/kill
///   between temp creation and rename leaves them behind forever), and
/// * `runtime-parent-*.lock` sentinels older than `max_age` that are **not
///   currently locked** (an old runtime that was hard-killed leaves the file;
///   a still-running runtime's sentinel is held and is always kept).
///
/// Returns the removed paths (for an accurate startup log line).
pub fn sweep_stale_runtime_files(
    config_dir: &Path,
    now: SystemTime,
    max_age: Duration,
) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(config_dir) else {
        return Vec::new();
    };
    let cutoff = now.checked_sub(max_age);
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_temp = name.starts_with('.') && name.contains(".tmp-");
        let is_parent_lock = is_parent_runtime_lock_name(name);
        let is_processing = name.starts_with("ui-request.json.processing-")
            || name.starts_with("second-instance.json.processing-");
        if !is_temp && !is_parent_lock && !is_processing {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if cutoff.is_some_and(|cutoff| modified >= cutoff) {
            continue;
        }
        let path = entry.path();
        if is_parent_lock
            && smoothscroll_platform::acquire_file_lock(&path, Duration::ZERO).is_none()
        {
            // Still held by a live runtime: not an orphan.
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}
/// Stable per-config-dir instance key: suffix for the tray host window class
/// (`SmoothScrollTrayHostNative_<key>`), so two runtimes using different config
/// dirs do not signal/target each other's tray host.
pub fn tray_instance_key(config_dir: &Path) -> String {
    instance_hash_hex(config_dir)
}

/// Session-local name of the runtime's auto-reset main wake event.
///
/// Signaled by the tray/hotkey threads ([`smoothscroll_platform::signal_main_wake`]) and by
/// the on-demand UI child after a settings save or quit message; the runtime's
/// main loop blocks on it instead of polling on a fixed sleep. Keyed by the
/// normalized config dir so a scratch/portable run never wakes the production
/// runtime (and vice versa).
pub fn main_wake_event_name(config_dir: &Path, cookie: u64) -> String {
    format!(
        "Local\\SmoothScrollMainWake_{}_{cookie:016x}",
        instance_hash_hex(config_dir)
    )
}

/// Session-local name of the auto-reset UI wake event: signaled by the runtime
/// when `ui-runtime.json` actually changes or a second UI request is forwarded
/// to an open UI child, which waits on it in a daemon thread and repaints.
/// Distinct from [`main_wake_event_name`] so UI-player wakeups can never be
/// consumed by the runtime loop (or vice versa).
pub fn ui_wake_event_name(config_dir: &Path, cookie: u64) -> String {
    format!(
        "Local\\SmoothScrollUiWake_{}_{cookie:016x}",
        instance_hash_hex(config_dir)
    )
}
pub(super) fn instance_hash_hex(config_dir: &Path) -> String {
    // Canonicalize when possible so 8.3 short names, symlinks/junctions and
    // `\\?\` spellings of one directory share instance keys (tray class, wake
    // events, settings lock, single-instance mutex). The default config dir
    // keeps the historical lexical spelling so a still-running older binary
    // keeps the same tray class and wake names during an upgrade.
    let norm = if same_directory(config_dir, &default_config_dir()) {
        normalize_path(&default_config_dir())
    } else {
        fs::canonicalize(config_dir)
            .map(|p| normalize_path(&p))
            .unwrap_or_else(|_| normalize_path(config_dir))
    }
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
