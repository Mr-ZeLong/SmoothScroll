//! Runtime snapshot (`ui-runtime.json`) publishing/applying and clearing for
//! the on-demand UI child.

use crate::shared::RuntimeFile;

use super::*;

/// True when the runtime may skip serializing/writing `ui-runtime.json`:
/// the structured snapshot equals the last one written and the file still
/// exists. Everything else (changed state, missing/tampered file) rewrites.
pub(super) fn snapshot_unchanged(
    last: Option<&RuntimeFile>,
    rf: &RuntimeFile,
    path_exists: bool,
) -> bool {
    path_exists && last == Some(rf)
}

/// Apply a runtime snapshot written by the tray runtime to a UI child's
/// shared state.
pub(crate) fn apply_runtime_file(shared: &Shared, rt: &RuntimeFile) {
    let mut inner = shared.lock();
    inner.os_reduce_motion = rt.os_reduce_motion;
    inner.runtime.hook_ok = rt.hook_ok;
    inner.runtime.hook_error = rt.hook_error.clone();
    inner.runtime.hotkey_ok = rt.hotkey_ok;
    inner.runtime.hotkey_error = rt.hotkey_error.clone();
    inner.runtime.compositor_active = rt.compositor_active;
    inner.runtime.pacer_label = rt.pacer_label.clone();
    if rt.app_process.is_empty() {
        inner.current_app = None;
    } else {
        inner.current_app = Some(platform::AppTarget {
            process_name: rt.app_process.clone(),
            display_name: rt.app_display.clone(),
            monitor_device: rt.app_monitor_device.clone(),
            is_elevated: rt.app_is_elevated,
            is_windows_app: rt.app_is_windows_app,
            ..Default::default()
        });
    }
}

impl Runtime {
    /// Remove `ui-runtime.json` and reset the write cache once no UI child is
    /// alive, so a stale foreground/pacer snapshot cannot be read later.
    pub(super) fn clear_runtime_snapshot(&mut self) {
        let _ = std::fs::remove_file(self.paths.config_dir.join("ui-runtime.json"));
        let _ = std::fs::remove_file(self.paths.config_dir.join("ui-request.json"));
        self.last_runtime_file = None;
    }

    /// Publish current-app/runtime state to `ui-runtime.json`. Unchanged
    /// snapshots return before JSON serialization and file I/O; only an
    /// actual change (or a missing snapshot file) is serialized once, written
    /// and signaled to the UI child.
    pub(super) fn write_runtime_snapshot(&mut self) {
        let rf = {
            let inner = self.shared.lock();
            let (app_process, app_display, app_monitor_device, app_is_elevated, app_is_windows_app) =
                inner
                    .current_app
                    .as_ref()
                    .map(|a| {
                        (
                            a.process_name.clone(),
                            a.display_name.clone(),
                            a.monitor_device.clone(),
                            a.is_elevated,
                            a.is_windows_app,
                        )
                    })
                    .unwrap_or_default();
            RuntimeFile {
                app_process,
                app_display,
                app_monitor_device,
                app_is_elevated,
                app_is_windows_app,
                hook_ok: inner.runtime.hook_ok,
                hook_error: inner.runtime.hook_error.clone(),
                hotkey_ok: inner.runtime.hotkey_ok,
                hotkey_error: inner.runtime.hotkey_error.clone(),
                compositor_active: inner.runtime.compositor_active,
                pacer_label: inner.runtime.pacer_label.clone(),
                os_reduce_motion: inner.os_reduce_motion,
            }
        };
        let path = self.paths.config_dir.join("ui-runtime.json");
        // The cache is only valid while the file still exists: if it was
        // deleted/tampered, rewrite even when the snapshot is unchanged.
        if snapshot_unchanged(self.last_runtime_file.as_ref(), &rf, path.exists()) {
            return;
        }
        let json = match serde_json::to_string(&rf) {
            Ok(json) => json,
            Err(err) => {
                self.log_snapshot_write_failure(format_args!("snapshot serialize failed: {err}"));
                return;
            }
        };
        if rf.write_json(&path, &json) {
            self.last_runtime_file = Some(rf);
            // Snapshot actually changed: wake the UI child immediately so it
            // refreshes current-app/runtime status on its next frame instead
            // of waiting for its idle fallback poll (1 s).
            self.signal_ui_wake();
        } else {
            self.log_snapshot_write_failure(format_args!("snapshot write failed"));
        }
    }

    /// Rate-limited diagnostic for repeated `ui-runtime.json` write failures
    /// (the snapshot is retried on the next publish tick because
    /// `last_runtime_file` is not updated on failure).
    fn log_snapshot_write_failure(&mut self, detail: std::fmt::Arguments<'_>) {
        let now = Instant::now();
        let due = self
            .last_snapshot_write_failure_log
            .is_none_or(|last| now.duration_since(last) >= ENGINE_RESPAWN_LOG_INTERVAL);
        if due {
            self.last_snapshot_write_failure_log = Some(now);
            self.paths
                .log(&format!("ui-runtime snapshot: {detail}; will retry"));
        }
    }
}
