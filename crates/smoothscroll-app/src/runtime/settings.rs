//! Settings reload, runtime-owned `enabled` toggle save/retry and hotkey/tray
//! tooltip application.

use super::*;

impl Runtime {
    pub(super) fn apply_hotkey(&mut self, settings: &smoothscroll_core::settings::AppSettings) {
        let desired = (
            settings.enable_global_hotkey,
            settings.hotkey_accelerator.clone(),
        );
        let effective =
            hotkey_effective(settings.enable_global_hotkey, &settings.hotkey_accelerator);
        // Only re-register when enable/accelerator actually changed; unrelated
        // settings reloads (sliders, theme, ...) must not unregister the hotkey.
        if self.hotkey_applied.as_ref() == Some(&desired) {
            // Already applied. If a previous change failed and the settings were
            // reverted to the working accelerator, clear the failure/retry state
            // so the status recovers and no retry keeps firing at the health tick.
            if self.hotkey_retry_at.take().is_some() || self.hotkey_failures != 0 {
                self.hotkey_failures = 0;
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = effective;
                    r.hotkey_error = None;
                });
            }
            return;
        }
        let Some(hotkey) = self.hotkey.as_ref() else {
            return;
        };
        // A service whose thread/control window never started can never
        // register a hotkey: treat it as terminal instead of retrying forever
        // with 5..60 s backoff (audit P3 hotkey unavailable retry). A failed
        // registration against an available service (accelerator temporarily
        // taken, etc.) stays retryable.
        let service_available = hotkey.is_available() && hotkey.is_running();
        let result = if !service_available {
            Err(HOTKEY_SERVICE_UNAVAILABLE_ERROR.to_owned())
        } else if effective {
            hotkey.set(&settings.hotkey_accelerator)
        } else {
            // Empty accelerator unregisters; older platform builds reported an
            // invalid-accelerator error after unregistering, which is fine.
            match hotkey.set("") {
                Ok(()) => Ok(()),
                Err(err) if err.contains("invalid hotkey") || err.contains("expected e.g.") => {
                    Ok(())
                }
                Err(err) => Err(err),
            }
        };
        match hotkey_attempt_outcome(service_available, &result) {
            HotkeyAttemptOutcome::Applied => {
                self.hotkey_applied = Some(desired);
                self.hotkey_failures = 0;
                self.hotkey_retry_at = None;
                if effective {
                    self.paths.log(&format!(
                        "hotkey registered: {}",
                        settings.hotkey_accelerator.trim()
                    ));
                } else {
                    self.paths.log("hotkey disabled");
                }
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = effective;
                    r.hotkey_error = None;
                });
            }
            HotkeyAttemptOutcome::ServiceUnavailable => {
                // Terminal: no hotkey can register until the app restarts. Record
                // the desired tuple so unrelated reloads (and the early-return
                // branch above) do not re-evaluate or re-log, clear retry state,
                // and report the failure in the runtime status. Keep the error
                // empty when the hotkey is intentionally disabled so the UI does
                // not show an error for a setting the user turned off.
                self.hotkey_applied = Some(desired);
                self.hotkey_failures = 0;
                self.hotkey_retry_at = None;
                self.paths.log(if effective {
                    "hotkey service unavailable; global hotkey disabled until app restart (no retry)"
                } else {
                    "hotkey service unavailable; hotkey stays disabled (no retry)"
                });
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = false;
                    r.hotkey_error = effective.then(|| HOTKEY_SERVICE_UNAVAILABLE_ERROR.to_owned());
                });
            }
            HotkeyAttemptOutcome::InvalidAccelerator => {
                // Deterministic failure: the accelerator is rejected by
                // `parse_hotkey` (e.g. bare F12/Shift+F12, which Windows reserves
                // for the debugger, or Ctrl+Alt+Del) or otherwise cannot be
                // parsed. Retrying the same setting can never succeed, so do not
                // schedule a backoff retry or re-attempt on every unrelated
                // settings reload: record the desired tuple as attempted (the
                // early-return branch skips it until the setting changes), clear
                // retry state, and surface the error (hotkey_ok=false).
                // The platform parses before touching the current registration,
                // so a previously registered hotkey stays active ("keep old
                // registration" semantics); the status reports the requested
                // accelerator as failed.
                let err = result.err().unwrap_or_default();
                self.hotkey_applied = Some(desired);
                self.hotkey_failures = 0;
                self.hotkey_retry_at = None;
                self.paths.log(&format!(
                    "hotkey accelerator rejected (deterministic; not retrying): {err}"
                ));
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = false;
                    r.hotkey_error = Some(err);
                });
            }
            HotkeyAttemptOutcome::RetryWithBackoff => {
                // Do NOT record the failed desired tuple as applied: that made
                // unrelated settings reloads skip `apply_hotkey` forever after
                // one failure (e.g. the accelerator was temporarily taken).
                // Keep the previous applied tuple and retry on reload / health
                // tick with backoff.
                let err = result.err().unwrap_or_default();
                self.hotkey_failures = self.hotkey_failures.saturating_add(1);
                let backoff = hotkey_retry_backoff(self.hotkey_failures);
                self.hotkey_retry_at = Some(Instant::now() + backoff);
                self.paths.log(&format!(
                    "hotkey registration failed (attempt {}; retrying in {} ms): {err}",
                    self.hotkey_failures,
                    backoff.as_millis()
                ));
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

    /// Reconcile the HKCU Run autostart value with a settings change that
    /// flipped `start_with_os` (Reset/Import/external edit, or a runtime
    /// toggle's merged save that picked up a concurrent change). Uses the same
    /// policy as the reload path: only for the default config dir and never
    /// while the settings file is write-locked (audit P3 autostart gap).
    pub(super) fn reconcile_autostart(
        &self,
        prev_start_with_os: bool,
        settings: &smoothscroll_core::settings::AppSettings,
        write_locked: bool,
    ) {
        if !autostart_reconcile_needed(
            prev_start_with_os,
            settings.start_with_os,
            write_locked,
            config::is_custom_config_dir(&self.paths.config_dir),
        ) {
            return;
        }
        match platform::set_autostart(settings.start_with_os) {
            Ok(()) => self.paths.log(&format!(
                "autostart: reconciled HKCU Run -> {} (settings reload)",
                if settings.start_with_os {
                    "enabled"
                } else {
                    "removed"
                }
            )),
            Err(err) => self
                .paths
                .log(&format!("autostart: reconcile failed: {err}")),
        }
    }

    /// Reload settings when the UI child (or a manual edit) rewrites
    /// `settings.json`: routing, hotkey, tooltip and pacer follow immediately.
    pub(super) fn poll_settings_reload(&mut self) {
        // Missing file. Normally keep current state and retry on the next poll
        // (another process may be replacing it). R24a: if we are write-locked
        // and the user deleted settings.json to recover, two consecutive
        // missing polls confirm the deletion: clear the write lock (keeping the
        // in-memory settings, which for a corrupt lock are already defaults +
        // in-memory toggles) so edits/toggles can recreate the file. A single
        // transient gap never unlocks.
        if !self.paths.settings.is_file() {
            if self.shared.lock().write_lock.is_some() {
                if config::missing_write_locked_confirmed(&self.paths.settings) {
                    let cleared = {
                        let mut inner = self.shared.lock();
                        inner.write_lock.take().is_some()
                    };
                    if cleared {
                        self.paths.log(
                            "settings file deleted while write-locked; write lock cleared (in-memory settings kept)",
                        );
                        self.signal_ui_wake();
                    }
                }
            } else {
                config::reset_missing_write_locked_confirmation(&self.paths.settings);
            }
            return;
        }
        // The file is back: any earlier missing observation no longer counts
        // toward a deletion confirmation.
        config::reset_missing_write_locked_confirmation(&self.paths.settings);
        // Single read + content-signature check (not mtime: FAT/exFAT 2 s /
        // 10 ms, SMB shares and same-tick rewrites can keep the mtime unchanged
        // while the contents changed). Unchanged polls return before JSON
        // parsing; a changed file is parsed from the same text we hashed.
        // `load_settings_for_poll_if_changed` returns None for transient read
        // errors and for an unconfirmed first parse/non-UTF8 failure (the next
        // poll retries without advancing `settings_sig`); a confirmed corrupt
        // file carries the write lock and the signature of its bytes.
        let Some(loaded) = config::load_settings_for_poll_if_changed(
            &self.paths.settings,
            &self.paths,
            self.settings_sig,
        ) else {
            return;
        };
        // Prefer the signature of the exact text the load read (same-source,
        // audit R-4): if a writer replaced the file between the read and here,
        // the in-memory settings correspond to `loaded.signature`.
        self.settings_sig = loaded.signature.or(self.settings_sig);
        let mut settings = loaded.settings;
        let write_lock = loaded.write_lock;
        let locked = write_lock.is_some();
        // Keep a pending runtime toggle visible (and retrying) even while the
        // disk file is write-locked: when the lock clears (unlock/reset/delete),
        // the retry merges the toggle onto the latest disk settings.
        if let Some(pending) = self.pending_enabled {
            settings.enabled = pending;
        }
        let (changed, prev_start_with_os) = {
            let mut inner = self.shared.lock();
            let prev_start = inner.settings.start_with_os;
            let changed = inner.settings != settings || inner.write_lock != write_lock;
            inner.settings = settings.clone();
            inner.write_lock = write_lock;
            (changed, prev_start)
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
        // Reset / Import / unlock-reset change `start_with_os` outside the UI's
        // autostart toggle path; reconcile the HKCU Run value so the registry
        // matches the saved preference immediately (custom config dirs never
        // touch autostart).
        self.reconcile_autostart(prev_start_with_os, &settings, locked);
        // Disk settings changed (UI child save merge or external edit): wake
        // the live UI child so it re-reads immediately instead of waiting for
        // its ~1 s fallback poll.
        self.signal_ui_wake();
    }

    pub(super) fn toggle_smoothing(&mut self) {
        // Apply any settings change that landed on disk since the last poll
        // before deciding the new value: a UI save and a tray/hotkey event can
        // be handled in the same loop iteration (tray/hotkey first), and
        // flipping a stale cached `enabled` would swallow the toggle.
        self.poll_settings_reload();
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
        // Captured before the merged save so a concurrent Reset/Import that
        // changed `start_with_os` (picked up by the merge below) is reconciled
        // in the Saved branch too, not only on the next reload poll (which
        // will skip because `settings_sig` advances to this save; audit P3).
        let prev_start_with_os = fallback.start_with_os;
        match config::update_settings_timeout(
            &self.paths,
            &fallback,
            |s| {
                s.enabled = desired;
            },
            TOGGLE_SAVE_LOCK_TIMEOUT,
        ) {
            Ok(SettingsSaveOutcome::Saved {
                settings,
                signature,
            }) => {
                {
                    let mut inner = self.shared.lock();
                    inner.settings = settings.clone();
                    inner.write_lock = None;
                }
                self.publish_routing(settings.clone());
                self.update_tray_tooltip();
                // The merged save may also have picked up a concurrent
                // UI/external change to the hotkey or pacing mode. Apply those
                // now: `settings_sig` is advanced below, so the regular
                // reload poll treats this file as already seen and would skip
                // the hotkey/pacer side effects.
                self.apply_hotkey(&settings);
                if settings.compositor_pacing != self.pacer_compositor && self.wheel_tx.is_some() {
                    self.start_pacer(settings.compositor_pacing);
                }
                // The merged save may have absorbed a concurrent Reset/Import
                // that changed `start_with_os`; reconcile HKCU Run here with the
                // same policy as `poll_settings_reload`, because advancing
                // `settings_sig` below makes the next reload poll skip the file.
                self.reconcile_autostart(prev_start_with_os, &settings, false);
                // The signature was computed while the settings lock was still
                // held, from the exact bytes we just saved (audit P2-9). Do not
                // re-hash the file here after the lock is released: a concurrent
                // save could replace it and we would cache the newer content's
                // signature while keeping this older snapshot in memory, so the
                // reload poll would skip the concurrent change indefinitely.
                self.settings_sig = Some(signature);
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
                // Disk is write-locked: keep the toggle in memory AND pending,
                // retrying with backoff until the lock clears (unlock/reset/
                // delete) instead of dropping it. Wake the UI so its status
                // pill/toggle converges to the optimistic in-memory value and
                // write-lock state.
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
                self.save_failures = self.save_failures.saturating_add(1);
                let backoff = config::save_retry_backoff(self.save_failures);
                self.paths.log(&format!(
                    "toggle smoothing -> {desired} (in-memory only; settings file is write-locked); retrying in {} ms",
                    backoff.as_millis()
                ));
                self.pending_enabled = Some(desired);
                self.dirty = true;
                self.dirty_since = Some(Instant::now() + backoff);
                self.signal_ui_wake();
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
                // Optimistic toggle state changed in memory even though the
                // save failed; wake the UI so it converges on the pending
                // value instead of waiting for its idle poll.
                self.signal_ui_wake();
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
}

/// Whether the global hotkey should actually be registered (and reported as
/// active): `enable_global_hotkey` must be true **and** the accelerator must be
/// non-empty. An empty/whitespace accelerator means "disabled" even when
/// `enable_global_hotkey` is true (core S-3: sanitize keeps an intentional
/// empty accelerator empty instead of resetting it to the default); that is an
/// intentional disabled state, not a registration failure, so no retry is
/// scheduled and `hotkey_ok` stays false.
pub(super) fn hotkey_effective(enable_global_hotkey: bool, accelerator: &str) -> bool {
    enable_global_hotkey && !accelerator.trim().is_empty()
}

/// Error text reported to the runtime status / UI when the hotkey service is
/// permanently unavailable (platform's `HotkeyService::set` uses the
/// "hotkey service is not available" wording for the same condition).
const HOTKEY_SERVICE_UNAVAILABLE_ERROR: &str = "hotkey service unavailable";

/// Classification of one hotkey registration attempt (audit P3 hotkey
/// unavailable retry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HotkeyAttemptOutcome {
    /// Registration/unregistration succeeded.
    Applied,
    /// The accelerator itself is invalid/reserved (deterministic: retrying the
    /// same value cannot succeed; e.g. bare F12/Shift+F12 rejected by
    /// `parse_hotkey`, or the Windows-reserved Ctrl+Alt+Del). The platform
    /// parses before touching the current registration, so an existing
    /// registration is kept; no retry is scheduled.
    InvalidAccelerator,
    /// Transient registration failure (e.g. the chord is held by another app):
    /// retry with 5..60 s backoff on reload / health ticks.
    RetryWithBackoff,
    /// The hotkey service itself is unavailable (thread/control window never
    /// started): terminal; record the desired tuple, clear retries, log once.
    ServiceUnavailable,
}

/// Classify a hotkey attempt. Pure so the terminal-vs-retry policy is
/// testable: an unavailable service (or platform's "not available" error text)
/// is terminal, and an invalid/reserved accelerator (platform's "invalid hotkey
/// accelerator ..." text, e.g. bare F12/Shift+F12 after `parse_hotkey` rejects
/// them) is a deterministic failure that is not retried. Only transient
/// failures ("taken"/timeout/other registration errors) stay retryable because
/// the competing registration may disappear later.
pub(super) fn hotkey_attempt_outcome(
    service_available: bool,
    set_result: &Result<(), String>,
) -> HotkeyAttemptOutcome {
    if !service_available {
        return HotkeyAttemptOutcome::ServiceUnavailable;
    }
    match set_result {
        Ok(()) => HotkeyAttemptOutcome::Applied,
        Err(err) if err.contains("hotkey service is not available") => {
            HotkeyAttemptOutcome::ServiceUnavailable
        }
        Err(err) if err.contains("invalid hotkey accelerator") || err.contains("expected e.g.") => {
            HotkeyAttemptOutcome::InvalidAccelerator
        }
        Err(_) => HotkeyAttemptOutcome::RetryWithBackoff,
    }
}

/// Whether a settings change must reconcile the HKCU Run autostart entry.
/// Pure policy shared by [`Runtime::poll_settings_reload`] and the
/// runtime-toggle `Saved` branch (audit P3 autostart gap):
/// * only when `start_with_os` actually changed,
/// * never while the settings file is write-locked (fallback defaults are not
///   the user's preference),
/// * never for a custom `--config-dir` (the Run value is exe-only and belongs
///   to the default production config).
pub(super) fn autostart_reconcile_needed(
    prev_start_with_os: bool,
    next_start_with_os: bool,
    write_locked: bool,
    custom_config_dir: bool,
) -> bool {
    !write_locked && !custom_config_dir && prev_start_with_os != next_start_with_os
}

/// Backoff before retrying a failed global-hotkey registration: 5 s, 10 s,
/// 20 s, 40 s, then capped at 60 s (`HOTKEY_RETRY_MIN`/`HOTKEY_RETRY_MAX`).
pub(super) fn hotkey_retry_backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(4);
    let secs = HOTKEY_RETRY_MIN
        .as_secs()
        .saturating_mul(1u64 << shift)
        .min(HOTKEY_RETRY_MAX.as_secs());
    Duration::from_secs(secs)
}

/// Replace the hot-path routing snapshot: build the new `Arc` before taking
/// the write lock, which only swaps the pointer. Hook callbacks cloning the
/// inner `Arc` under a short read lock therefore never wait on a settings
/// clone, and readers that already cloned the old `Arc` keep a consistent
/// snapshot.
pub(super) fn publish_routing_snapshot(
    routing: &RwLock<Arc<RoutingSnapshot>>,
    settings: smoothscroll_core::settings::AppSettings,
) {
    // Build the settings + routing index snapshot (and Arc) before taking the
    // write lock, which only swaps the pointer (audit F4).
    let snapshot = Arc::new(RoutingSnapshot::from_settings(settings));
    let mut guard = routing.write().unwrap_or_else(|p| p.into_inner());
    *guard = snapshot;
}
