//! Monitor enumeration, window/process target resolution and running-app lists.
//!
//! Everything here is synchronous Win32. The hot path is
//! [`window_process::app_under_point`] (called from the low-level hook
//! callback): it caches the resolved window/process core for a short TTL and
//! caches per-PID process metadata (image path, display name, elevation) so a
//! wheel event does not re-run `QueryFullProcessImageNameW`/version queries or
//! `EnumDisplaySettingsW` every time. The hook path is deliberately lazy:
//! version-resource display names, top-level UWP `EnumWindows` scans and full
//! monitor queries are only performed by full-resolution callers
//! (`foreground_app`, `app_from_hwnd`, `app_under_cursor`, `list_running_apps`,
//! `list_monitors`) and cached for the hook path to reuse.
//!
//! Submodules:
//! * [`window_process`]: caches, process metadata, target/core resolution and
//!   public app queries.
//! * [`uwp`]: UWP frame-host -> hosted CoreWindow resolution + cache.
//! * [`monitor`]: monitor enumeration and per-monitor metadata.
//! * [`running_apps`]: the app picker list.

mod monitor;
mod running_apps;
mod uwp;
mod window_process;

pub(crate) use monitor::{list_monitors, primary_refresh_hz};
pub(crate) use running_apps::list_running_apps;
pub(crate) use window_process::{
    app_from_hwnd, app_under_cursor, app_under_point, cursor_position, cursor_refresh_hz,
    foreground_app,
};
