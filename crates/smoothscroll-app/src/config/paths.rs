//! Config-directory layout, path normalization and per-config-dir instance keys
//! (settings mutex name, tray instance key, named wake events).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::logging::log_async;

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
    ///
    /// Enqueued to the background batch writer ([`log_async`]): callers never
    /// touch the filesystem; normal exits call [`super::logging::flush_log`] so
    /// queued lines are persisted. Lines appear within ~100 ms (or on flush).
    pub fn log(&self, message: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{secs}] {message}\n");
        log_async(&self.log_file, &line);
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
/// Stable per-config-dir instance key: suffix for the tray host window class
/// (`SmoothScrollTrayHostNative_<key>`), so two runtimes using different config
/// dirs do not signal/target each other's tray host.
pub fn tray_instance_key(config_dir: &Path) -> String {
    instance_hash_hex(config_dir)
}

/// Session-local name of the runtime's auto-reset main wake event.
///
/// Signaled by the tray/hotkey threads ([`smoothscroll_platform::signal_main_wake`]) and by
/// the on-demand UI child after a settings save, stats-reset request or quit
/// message; the runtime's main loop blocks on it instead of polling on a fixed
/// sleep. Keyed by the normalized config dir so a scratch/portable run never
/// wakes the production runtime (and vice versa).
pub fn main_wake_event_name(config_dir: &Path) -> String {
    format!(
        "Local\\SmoothScrollMainWake_{}",
        instance_hash_hex(config_dir)
    )
}

/// Session-local name of the auto-reset UI wake event: signaled by the runtime
/// when `ui-runtime.json` actually changes or a second UI request is forwarded
/// to an open UI child, which waits on it in a daemon thread and repaints.
/// Distinct from [`main_wake_event_name`] so UI-player wakeups can never be
/// consumed by the runtime loop (or vice versa).
pub fn ui_wake_event_name(config_dir: &Path) -> String {
    format!(
        "Local\\SmoothScrollUiWake_{}",
        instance_hash_hex(config_dir)
    )
}
pub(super) fn instance_hash_hex(config_dir: &Path) -> String {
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
