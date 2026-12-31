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
//! are slim: `display_name` and `exe_path` are empty, `title` is empty for
//! non-frame roots (a UWP frame-host hook target still carries the frame/child
//! title used for matching), and `monitor_friendly` is the cheap fallback
//! `"Display N"` rather than the device description; routing/engine only read
//! `pid`, `process_name`, `monitor_device`, `monitor_height_px`, `is_elevated`
//! and `is_windows_app`. [`invalidate_monitor_cache`] drops the monitor and
//! hook-target caches together so a display change cannot leave an old
//! topology in a cached target.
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

/// Display-cache generation shared by the monitor cache and the hook-path
/// target caches.
///
/// [`invalidate_monitor_cache`] advances it while holding every cache lock; a
/// fill captures it before reading the display state and is only published
/// while it is unchanged, so a fill that raced an invalidation can never restore
/// pre-change data nor overwrite a fresher entry. Readers capture the
/// generation under the same cache lock they read the entry with, so a
/// pre-change entry can never be paired with the post-invalidation generation.
static DISPLAY_CACHE_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Current display-cache generation (see [`invalidate_monitor_cache`]).
pub(super) fn display_cache_generation() -> u64 {
    DISPLAY_CACHE_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

/// Advance the display-cache generation (called by
/// [`invalidate_monitor_cache`] with all cache locks held).
fn bump_display_cache_generation() -> u64 {
    DISPLAY_CACHE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1
}

/// True when no display-cache invalidation happened since `fill_generation` was
/// captured; fills computed across an invalidation must not be published.
pub(super) fn fill_generation_current(fill_generation: u64, current_generation: u64) -> bool {
    fill_generation == current_generation
}

pub(crate) use monitor::{invalidate_monitor_cache, list_monitors, primary_refresh_hz};
pub(crate) use running_apps::list_running_apps;
pub(crate) use window_process::{
    app_from_hwnd, app_under_cursor, app_under_point, app_under_point_arc, cursor_position,
    cursor_refresh_hz, foreground_app, foreground_window_hwnd,
};

/// Serializes tests that touch the process-wide monitor/target caches (the
/// monitor cache invalidation test runs concurrently with the rest of the
/// platform unit tests).
#[cfg(test)]
pub(crate) fn cache_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
