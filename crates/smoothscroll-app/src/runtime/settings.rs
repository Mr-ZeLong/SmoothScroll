//! Settings reload, runtime-owned `enabled` toggle save/retry, hotkey/tray
//! tooltip application and stats persistence/reset.

use super::*;

impl Runtime {
    pub(super) fn apply_hotkey(&mut self, settings: &smoothscroll_core::settings::AppSettings) {
        let desired = (
            settings.enable_global_hotkey,
            settings.hotkey_accelerator.clone(),
        );
        // Only re-register when enable/accelerator actually changed; unrelated
        // settings reloads (sliders, theme, ...) must not unregister the hotkey.
        if self.hotkey_applied.as_ref() == Some(&desired) {
            return;
        }
        let Some(hotkey) = self.hotkey.as_ref() else {
            return;
        };
        let result = if settings.enable_global_hotkey {
            hotkey.set(&settings.hotkey_accelerator)
        } else {
            // Empty accelerator unregisters; older platform builds report an
            // invalid-accelerator error after unregistering, which is fine.
            match hotkey.set("") {
                Ok(()) => Ok(()),
                Err(err) if err.contains("invalid hotkey") || err.contains("expected e.g.") => {
                    Ok(())
                }
                Err(err) => Err(err),
            }
        };
        self.hotkey_applied = Some(desired);
        match result {
            Ok(()) => {
                if settings.enable_global_hotkey && !settings.hotkey_accelerator.trim().is_empty() {
                    self.paths.log(&format!(
                        "hotkey registered: {}",
                        settings.hotkey_accelerator.trim()
                    ));
                } else {
                    self.paths.log("hotkey disabled");
                }
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = settings.enable_global_hotkey;
                    r.hotkey_error = None;
                });
            }
            Err(err) => {
                self.paths
                    .log(&format!("hotkey registration failed: {err}"));
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = false;
                    r.hotkey_error = Some(err);
                });
            }
        }
    }

    pub(super) fn update_tray_tooltip(&self) {
        if let Some(tray) = self.tray.as_ref() {
            let settings = self.shared.settings();
            tray.set_tooltip(&tray_tooltip(&settings));
        }
    }

    /// Reload settings when the UI child (or a manual edit) rewrites
    /// `settings.json`: routing, hotkey, tooltip and pacer follow immediately.
    pub(super) fn poll_settings_reload(&mut self) {
        let Some(m) = file_mtime_opt(&self.paths.settings) else {
            // File temporarily missing (e.g. another process replacing it):
            // keep current state and retry on the next poll instead of
            // adopting fresh defaults.
            return;
        };
        if Some(m) == self.settings_mtime {
            return;
        }
        // Skip transient read errors without advancing `settings_mtime` so the
        // next poll retries; a real parse error still yields the corrupt lock.
        let Some(loaded) = config::load_settings_for_poll(&self.paths.settings, &self.paths) else {
            return;
        };
        self.settings_mtime = Some(m);
        let mut settings = loaded.settings;
        let write_lock = loaded.write_lock;
        if write_lock.is_some() {
            // A renderer/runtime reload found a corrupt/newer-schema file: drop
            // any pending toggle retry instead of fighting the write lock.
            self.pending_enabled = None;
            self.dirty = false;
            self.dirty_since = None;
        } else if let Some(pending) = self.pending_enabled {
            // Keep the optimistic runtime toggle visible until its retry lands.
            settings.enabled = pending;
        }
        let changed = {
            let mut inner = self.shared.lock();
            let changed = inner.settings != settings || inner.write_lock != write_lock;
            inner.settings = settings.clone();
            inner.write_lock = write_lock;
            changed
        };
        if !changed {
            return;
        }
        self.paths.log("settings reloaded from disk");
        self.publish_routing(settings.clone());
        self.apply_hotkey(&settings);
        self.update_tray_tooltip();
        if settings.compositor_pacing != self.pacer_compositor && self.wheel_tx.is_some() {
            self.start_pacer(settings.compositor_pacing);
        }
        // Disk settings changed (UI child save merge or external edit): wake
        // the live UI child so it re-reads immediately instead of waiting for
        // its ~1 s fallback poll.
        self.signal_ui_wake();
    }

    pub(super) fn toggle_smoothing(&mut self) {
        let desired = !self.shared.settings().enabled;
        self.apply_runtime_enabled(desired);
    }

    /// Apply the runtime-owned `enabled` toggle. The runtime never writes its
    /// whole in-memory snapshot: under the cross-process settings mutex it
    /// reloads the latest disk settings, overlays only `enabled`, and saves, so
    /// a concurrent UI edit is preserved. On failure the desired value stays in
    /// `pending_enabled` and is retried with backoff.
    pub(super) fn apply_runtime_enabled(&mut self, desired: bool) {
        let fallback = self.shared.settings();
        match config::update_settings_timeout(
            &self.paths,
            &fallback,
            |s| {
                s.enabled = desired;
            },
            TOGGLE_SAVE_LOCK_TIMEOUT,
        ) {
            Ok(SettingsSaveOutcome::Saved { settings, mtime }) => {
                {
                    let mut inner = self.shared.lock();
                    inner.settings = settings.clone();
                    inner.write_lock = None;
                }
                self.publish_routing(settings);
                self.update_tray_tooltip();
                self.settings_mtime = mtime;
                self.pending_enabled = None;
                self.dirty = false;
                self.dirty_since = None;
                self.save_failures = 0;
                self.paths.log(&format!("toggle smoothing -> {desired}"));
                // The saved toggle is visible to the live UI child's status
                // pill/toggle: wake it so it refreshes immediately instead of
                // waiting for its idle fallback poll.
                self.signal_ui_wake();
            }
            Ok(SettingsSaveOutcome::WriteLocked { write_lock }) => {
                // Disk is write-locked: keep the toggle in memory only.
                let mut settings = fallback;
                settings.enabled = desired;
                settings.sanitize();
                {
                    let mut inner = self.shared.lock();
                    inner.settings = settings.clone();
                    inner.write_lock = write_lock;
                }
                self.publish_routing(settings);
                self.update_tray_tooltip();
                self.pending_enabled = None;
                self.dirty = false;
                self.dirty_since = None;
                self.save_failures = 0;
                self.paths.log(&format!(
                    "toggle smoothing -> {desired} (in-memory only; settings file is write-locked)"
                ));
            }
            Err(err) => {
                // Optimistic in-memory flip; a retry merges the toggle onto the
                // latest disk settings so concurrent UI edits are not lost.
                let mut settings = fallback;
                settings.enabled = desired;
                settings.sanitize();
                {
                    let mut inner = self.shared.lock();
                    inner.settings = settings.clone();
                }
                self.publish_routing(settings);
                self.update_tray_tooltip();
                self.save_failures = self.save_failures.saturating_add(1);
                let backoff = config::save_retry_backoff(self.save_failures);
                self.paths.log(&format!(
                    "toggle smoothing -> {desired}; save failed (attempt {}): {err}; retrying in {} ms",
                    self.save_failures,
                    backoff.as_millis()
                ));
                self.pending_enabled = Some(desired);
                self.dirty = true;
                self.dirty_since = Some(Instant::now() + backoff);
            }
        }
    }

    pub(super) fn retry_pending_toggle(&mut self) {
        match self.pending_enabled {
            Some(desired) => self.apply_runtime_enabled(desired),
            None => {
                self.dirty = false;
                self.dirty_since = None;
            }
        }
    }

    /// Publish a new routing snapshot for the mouse-hook callback. The
    /// replacement `Arc` is built before the write lock; the lock only swaps
    /// the pointer, so hook callbacks cloning the inner `Arc` under a short
    /// read lock never wait on a settings clone.
    pub(super) fn publish_routing(&self, settings: smoothscroll_core::settings::AppSettings) {
        publish_routing_snapshot(&self.routing, settings);
    }

    /// Persist `stats.json` when the in-memory stats revision changed since
    /// the last successful write (or startup). Unchanged ticks do no clone, no
    /// serialization and no file I/O.
    pub(super) fn save_stats(&mut self) {
        if let Some(rev) =
            persist_stats_if_changed(&self.shared, &self.paths.stats, self.last_stats_rev)
        {
            self.last_stats_rev = rev;
            // Persisted stats are visible in the UI child's Stats tab: wake it
            // so the new totals render immediately instead of on its idle poll.
            self.signal_ui_wake();
        }
    }

    /// Apply a stats-reset request written by the UI child. The runtime is the
    /// only `stats.json` writer, so the child resets its own view immediately
    /// and drops this one-shot request; here the runtime clears its in-memory
    /// stats and persists them so the reset is not overwritten by later saves.
    pub(super) fn poll_stats_reset_request(&mut self) {
        let path = &self.paths.stats_reset_request;
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let _ = std::fs::remove_file(path);
        let requested_ms = text.trim().parse::<i64>().unwrap_or(0);
        let age_ms = now_unix_ms().saturating_sub(requested_ms);
        if requested_ms > 0 && age_ms <= STATS_RESET_REQUEST_MAX_AGE_MS {
            self.shared.reset_stats();
            let (rev, snapshot) = self.shared.stats_with_rev();
            if config::write_stats(&self.paths.stats, &snapshot).is_ok() {
                self.last_stats_rev = rev;
                self.paths
                    .log("stats reset requested by UI; cleared and saved");
                // The persisted zero is the canonical reset state: wake the UI
                // child so it re-reads stats.json and drops stale totals.
                self.signal_ui_wake();
            } else {
                self.paths
                    .log("stats reset requested by UI, but saving stats.json failed");
            }
        } else {
            self.paths.log(&format!(
                "stats reset request ignored (stale/invalid, age {} ms)",
                age_ms
            ));
        }
    }
}

/// Replace the hot-path routing snapshot: build the new `Arc` before taking
/// the write lock, which only swaps the pointer. Hook callbacks cloning the
/// inner `Arc` under a short read lock therefore never wait on a settings
/// clone, and readers that already cloned the old `Arc` keep a consistent
/// snapshot.
pub(super) fn publish_routing_snapshot(
    routing: &RwLock<Arc<smoothscroll_core::settings::AppSettings>>,
    settings: smoothscroll_core::settings::AppSettings,
) {
    let settings = Arc::new(settings);
    let mut guard = routing.write().unwrap_or_else(|p| p.into_inner());
    *guard = settings;
}

/// Persist stats when the shared revision differs from `last_rev`, returning
/// the written revision (`Some`) on success. An unchanged revision returns
/// `None` before cloning `DailyStats`, serializing JSON or touching the file;
/// a failed write also returns `None`, leaving `last_rev` unchanged so the next
/// tick retries.
pub(super) fn persist_stats_if_changed(shared: &Shared, path: &Path, last_rev: u64) -> Option<u64> {
    // Cheap revision check first: an unchanged tick returns without cloning
    // `DailyStats`, serializing or touching the filesystem.
    if shared.stats_rev() == last_rev {
        return None;
    }
    let (rev, snapshot) = shared.stats_with_rev();
    config::write_stats(path, &snapshot).ok().map(|()| rev)
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
