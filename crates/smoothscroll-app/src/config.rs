//! Configuration paths, settings loading/saving, write-lock detection and a
//! small local logger. Preserves the Tauri app's on-disk layout:
//! `%APPDATA%\SmoothScroll\SmoothScroll\config\{settings,stats}.json`.
//!
//! Split by concern: [`paths`] (config-directory layout and per-config-dir
//! instance keys), [`logging`] (rotating append-only log), [`lock`]
//! (cross-process settings lock), [`settings_io`] (load/save/backup/atomic
//! writes), [`merge`] (read-modify-write updates), [`cookie`] (runtime
//! instance cookie) and [`stats`] (daily stats file I/O). Every public name is
//! re-exported here so callers keep using `crate::config::*`.

mod cookie;
mod legacy;
mod lock;
mod logging;
mod merge;
mod paths;
mod settings_io;
mod stats;
#[cfg(test)]
mod tests;

pub use cookie::{
    generate_runtime_cookie, read_runtime_cookie, remove_runtime_cookie, write_runtime_cookie,
};
pub use legacy::drop_legacy_persisted_keys;
pub use lock::SettingsLock;
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use lock::{settings_lock_name, SETTINGS_LOCK_TIMEOUT};
#[allow(unused_imports)]
// append_log_line/dropped_log_lines kept as public API for tests/diagnostics
pub use logging::{append_log_line, dropped_log_lines, flush_log, log_async};
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub(crate) use logging::{append_log_line_rotating, LOG_MAX_BYTES, LOG_ROTATIONS};
#[allow(unused_imports)] // test-only compatibility re-export (file-lock fallback tests)
pub(crate) use merge::update_settings_with;
pub use merge::{
    merge_settings_diff, update_settings, update_settings_timeout, SettingsSaveOutcome,
};
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use paths::{default_config_dir, same_directory};
pub use paths::{
    is_custom_config_dir, is_live_config_target, main_wake_event_name, tray_instance_key,
    ui_wake_event_name, AppPaths,
};
pub use settings_io::{
    load_settings, load_settings_for_poll, parse_imported_settings, save_retry_backoff,
    save_settings, write_file_atomic, LoadedSettings, WriteLockInfo, WriteLockKind,
};
pub use stats::{load_stats, write_stats};
