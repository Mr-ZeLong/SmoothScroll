//! Monitor enumeration, window/process target resolution and running-app lists.
//!
//! Everything here is synchronous Win32. The hot path is
//! [`window_process::app_under_point_arc`] (called from the low-level hook
//! callback): it caches the resolved `Arc<AppTarget>` for a short TTL keyed by
//! root HWND + monitor + validated PID so repeat wheel events under the same
//! window return a shared target without allocating or re-running process/
//! monitor queries. UWP frame-host roots are never stored in that root-keyed
//! cache (a shared frame can be re-hosted); a resolved hosted child uses a
//! separate validated cache that re-checks the frame owner, monitor, TTL and
//! the hosted child's HWND/liveness/PID on every hit (no cross-process title
//! read on the hit path). It also caches per-PID process metadata (image path,
//! display name, elevation), re-validating a process's creation time at most
//! once per 2 s grace window. The hook path is
//! deliberately lazy:
//! version-resource display names, top-level UWP `EnumWindows` scans and full
//! monitor queries are only performed by full-resolution callers
//! (`foreground_app`, `app_from_hwnd`, `app_under_cursor`, `list_running_apps`,
//! `list_monitors`) and cached for the hook path to reuse. Hook-path targets
//! are slim: `display_name`, `title`, `exe_path` and `monitor_friendly` are
//! empty because routing/engine only read the process/monitor/elevation fields.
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

pub(crate) use monitor::{invalidate_monitor_cache, list_monitors, primary_refresh_hz};
pub(crate) use running_apps::list_running_apps;
pub(crate) use window_process::{
    app_from_hwnd, app_under_cursor, app_under_point, app_under_point_arc, cursor_position,
    cursor_refresh_hz, foreground_app, foreground_window_hwnd,
};
