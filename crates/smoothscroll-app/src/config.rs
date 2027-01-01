//! Configuration paths, settings loading/saving, write-lock detection and a
//! small local logger. Preserves the v1.41 on-disk layout:
//! `%APPDATA%\SmoothScroll\SmoothScroll\config\settings.json`.
//!
//! Split by concern: [`paths`] (config-directory layout and per-config-dir
//! instance keys), [`logging`] (rotating append-only log), [`lock`]
//! (cross-process settings lock), [`settings_io`] (load/save/backup/atomic
//! writes), [`merge`] (read-modify-write updates), [`cookie`] (runtime
//! instance cookie). Every public name is re-exported here so callers keep
//! using `crate::config::*`.

mod cookie;
mod legacy;
mod lock;
mod logging;
mod merge;
mod paths;
mod settings_io;
#[cfg(test)]
mod tests;

#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use cookie::{
    generate_runtime_cookie, read_runtime_cookie, remove_runtime_cookie,
    remove_runtime_cookie_if_owned, write_runtime_cookie, write_runtime_cookie_replacing_stale,
};
#[allow(unused_imports)] // compatibility re-export used by tests / internal callers
pub use legacy::{drop_legacy_persisted_keys, LegacyCleanup};
pub use lock::SettingsLock;
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use lock::{settings_lock_name, SETTINGS_LOCK_TIMEOUT};
pub(crate) use logging::log_line;
#[allow(unused_imports)]
// append_log_line/dropped_log_lines kept as public API for tests/diagnostics
pub use logging::{
    append_log_line, dropped_log_lines, flush_log, log_async, set_file_logging_disabled,
};
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub(crate) use logging::{append_log_line_rotating, LOG_MAX_BYTES, LOG_ROTATIONS};
#[allow(unused_imports)] // test-only compatibility re-export (file-lock fallback tests)
pub(crate) use merge::update_settings_with;
#[allow(unused_imports)] // compatibility re-export used by tests / internal callers
pub use merge::{
    merge_settings_diff, update_settings, update_settings_timeout, SettingsSaveOutcome,
};
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use paths::{default_config_dir, same_directory};
#[allow(unused_imports)] // compatibility re-exports used by tests / internal callers
pub use paths::{
    default_config_dir_with, fallback_startup_log_path, is_custom_config_dir,
    is_drive_relative_config_dir, is_live_config_target, is_parent_runtime_lock_name,
    is_shutting_down, is_ui_closing_marker_name, main_wake_event_name, parent_runtime_lock_name,
    remove_shutting_down_marker, remove_ui_closing_marker, report_startup_error,
    shutting_down_marker_path, sweep_stale_runtime_files, tray_instance_key,
    ui_closing_marker_name, ui_closing_marker_path, ui_wake_event_name,
    write_fallback_startup_line, write_shutting_down_marker, write_ui_closing_marker, AppPaths,
    FALLBACK_STARTUP_LOG_NAME, SHUTTING_DOWN_FILE,
};
#[allow(unused_imports)] // compatibility re-export used by tests/internal callers
pub use settings_io::{
    file_signature, load_settings, load_settings_for_poll, load_settings_for_poll_if_changed,
    load_settings_read_only, missing_write_locked_confirmed, parse_imported_settings,
    reset_missing_write_locked_confirmation, save_retry_backoff, save_settings,
    save_settings_with_signature, write_file_atomic, write_file_atomic_nodurable, LoadedSettings,
    WriteLockInfo, WriteLockKind,
};
