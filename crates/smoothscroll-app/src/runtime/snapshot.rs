//! Runtime snapshot (`ui-runtime.json`) publishing/applying and clearing for
//! the on-demand UI child.

use crate::shared::RuntimeFile;

use super::*;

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
        self.last_runtime_json.clear();
    }

    /// Publish current-app/runtime state to `ui-runtime.json`.
    pub(super) fn write_runtime_snapshot(&mut self) {
        let rf = {
            let inner = self.shared.lock();
            let (app_process, app_display) = inner
                .current_app
                .as_ref()
                .map(|a| (a.process_name.clone(), a.display_name.clone()))
                .unwrap_or_default();
            RuntimeFile {
                app_process,
                app_display,
                hook_ok: inner.runtime.hook_ok,
                hook_error: inner.runtime.hook_error.clone(),
                hotkey_ok: inner.runtime.hotkey_ok,
                hotkey_error: inner.runtime.hotkey_error.clone(),
                compositor_active: inner.runtime.compositor_active,
                pacer_label: inner.runtime.pacer_label.clone(),
                os_reduce_motion: inner.os_reduce_motion,
            }
        };
        let json = serde_json::to_string(&rf).unwrap_or_default();
        let path = self.paths.config_dir.join("ui-runtime.json");
        // The cache is only valid while the file still exists: if it was
        // deleted/tampered, rewrite even when the snapshot is unchanged.
        if json == self.last_runtime_json && path.exists() {
            return;
        }
        if rf.write(&path) {
            self.last_runtime_json = json;
            // Snapshot actually changed: wake the UI child immediately so it
            // refreshes current-app/runtime status on its next frame instead
            // of waiting for its idle fallback poll (1 s).
            self.signal_ui_wake();
        }
    }
}
