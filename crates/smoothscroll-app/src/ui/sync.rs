//! UI-child sync: debounced direct saves, runtime→UI file polling, live stats
//! refresh and the cross-process request/quit paths. Extracted from
//! `ui/mod.rs`; the pure state-machine helpers live in `ui/logic.rs` and are
//! unit-tested there.

use eframe::egui;
use smoothscroll_platform as platform;
use std::time::{Duration, Instant, SystemTime};

use super::logic::{
    self, normalize_daily_stats, ui_request_label, ClientSaveAction, CLIENT_SAVE_LOCK_TIMEOUT,
};
use super::{SmoothApp, ToastKind};

/// Idle fallback repaint interval for the UI child's runtime→UI file poll.
///
/// Runtime-originated changes (settings save/reload, stats save/reset,
/// `ui-runtime.json` snapshot, forwarded request) signal the named UI wake
/// event and refresh immediately; this timer only bounds how long a missed
/// signal can go unnoticed. The 220 ms [`logic::CLIENT_POLL_INTERVAL`] still
/// gates the actual file checks when frames run for other reasons.
pub const CLIENT_IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1000);

/// Read a file's modification time, treating a missing/unreadable file as
/// "unknown" so the caller retries on the next poll.
pub(crate) fn file_mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

/// Whether the UI child runs its runtime→UI file checks on this frame: a named
/// wake event (`woken`) bypasses the 220 ms poll gate so runtime-originated
/// changes apply on the very next frame, otherwise the gate paces checks. The
/// idle fallback repaint from [`CLIENT_IDLE_POLL_INTERVAL`] is what eventually
/// runs them when nothing else wakes the UI.
fn client_poll_should_run(woken: bool, last_poll: Instant, now: Instant) -> bool {
    woken || logic::client_poll_due(last_poll, now)
}

impl SmoothApp {
    /// Mark the direct-save settings dirty after a UI edit, unless the runtime
    /// currently holds the settings write lock. A fresh edit gets a fresh
    /// debounce window even if the previous save attempt is still in backoff.
    pub(crate) fn mark_client_dirty(&mut self) {
        if !self.direct_save {
            return;
        }
        let locked = self.shared.lock().write_lock.is_some();
        if !locked {
            self.client_dirty = true;
            self.client_dirty_since = Some(Instant::now());
            self.client_retry_at = None;
        }
    }

    /// Clear the dirty/retry bookkeeping after a save, a locked disk, or a
    /// runtime-originated settings reload.
    fn reset_client_save_state(&mut self) {
        self.client_dirty = false;
        self.client_save_failures = 0;
        self.client_dirty_since = None;
        self.client_retry_at = None;
    }

    /// Record a failed direct save: bump the failure streak, schedule the next
    /// retry with exponential backoff and toast only the first failure of a
    /// streak (persistent disk errors must not spam toasts).
    fn record_client_save_failure(&mut self, err: &std::io::Error) {
        self.client_save_failures = self.client_save_failures.saturating_add(1);
        let backoff = crate::config::save_retry_backoff(self.client_save_failures);
        self.client_retry_at = Some(Instant::now() + backoff);
        self.shared.log(&format!(
            "ui child save failed (attempt {}): {err}; retrying in {} ms",
            self.client_save_failures,
            backoff.as_millis()
        ));
        if self.client_save_failures == 1 {
            self.push_toast(
                format!("{}: {err}", self.t("native.save_failed")),
                ToastKind::Error,
            );
        }
    }

    /// Drive the debounced direct save from the frame loop: either persist now
    /// or schedule the next frame to re-check the debounce/backoff deadline.
    pub fn drive_client_save(&mut self, ctx: &egui::Context) {
        if !self.direct_save || !self.client_dirty {
            return;
        }
        match logic::client_save_action(
            Instant::now(),
            self.client_dirty_since,
            self.client_retry_at,
        ) {
            ClientSaveAction::SaveNow => self.flush_client_save(),
            ClientSaveAction::Wait(wait) => ctx.request_repaint_after(wait),
        }
    }

    /// Persist settings from the UI child process: under the cross-process
    /// settings mutex, reload the latest disk settings and merge the UI's diff
    /// (`client_base` → current) onto them, so a runtime `enabled` toggle or
    /// other concurrent edit is preserved. Then atomically save and update the
    /// base snapshot.
    pub fn flush_client_save(&mut self) {
        if !self.direct_save || !self.client_dirty {
            return;
        }
        let (edited, dir, locked, base) = {
            let inner = self.shared.lock();
            (
                inner.settings.clone(),
                inner.config_dir.clone(),
                inner.write_lock.is_some(),
                self.client_base.clone(),
            )
        };
        if locked {
            return;
        }
        let base = base.unwrap_or_else(|| edited.clone());
        let paths = crate::config::AppPaths::resolve(Some(dir.to_string_lossy().as_ref()));
        let outcome = crate::config::update_settings_timeout(
            &paths,
            &base,
            |latest| {
                *latest = crate::config::merge_settings_diff(&base, &edited, latest);
            },
            CLIENT_SAVE_LOCK_TIMEOUT,
        );
        match outcome {
            Ok(crate::config::SettingsSaveOutcome::Saved { settings, mtime }) => {
                let language = settings.language.clone();
                let theme = settings.theme;
                {
                    let mut inner = self.shared.lock();
                    inner.settings = settings.clone();
                    inner.write_lock = None;
                }
                self.language = language;
                self.theme_pref = theme;
                self.client_base = Some(settings.clone());
                self.reset_client_save_state();
                self.last_settings_mtime = mtime;
                self.shared.log(&format!(
                    "ui child saved settings enabled={} (merged)",
                    settings.enabled
                ));
                // Wake the tray runtime immediately so it reloads routing from
                // the settings file we just wrote; the 300 ms file poll stays
                // as a fallback if the event is unavailable.
                platform::signal_main_wake();
            }
            Ok(crate::config::SettingsSaveOutcome::WriteLocked { write_lock }) => {
                // Disk cannot be written until the user unlocks: keep the edits
                // visible in memory, show the locked banner, and stop retrying.
                self.shared.lock().write_lock = write_lock;
                self.reset_client_save_state();
                self.shared
                    .log("ui child save skipped: settings file is write-locked");
            }
            Err(err) => {
                self.record_client_save_failure(&err);
            }
        }
    }

    /// In the UI child process, pull changes made by the tray runtime (hotkey
    /// or tray toggle, current app, runtime status) and refresh the window.
    pub fn poll_client_files(&mut self, ctx: &egui::Context) {
        if !self.direct_save {
            return;
        }
        // Idle fallback only: runtime-originated changes arrive through the
        // named UI wake event and request an immediate repaint (`wake_ui`),
        // including settings/stats save/reload writes. This ~1 s timer bounds
        // missed-signal latency without waking the idle UI 4–5x/s; the 220 ms
        // check gate below still paces file checks on frames run for any other
        // reason (egui keeps the smallest requested delay).
        ctx.request_repaint_after(CLIENT_IDLE_POLL_INTERVAL);
        let now = Instant::now();
        // The runtime signals the named UI wake event when `ui-runtime.json`
        // changes, a UI request is forwarded, or runtime-generated settings /
        // stats writes land; consume that wake here so this frame refreshes the
        // files immediately instead of waiting for the 220 ms gate (which
        // remains the fallback when no event arrives).
        let woken = self.shared.take_wake_pending();
        if !client_poll_should_run(woken, self.last_file_poll, now) {
            return;
        }
        self.last_file_poll = now;
        let dir = self.shared.lock().config_dir.clone();
        let paths = crate::config::AppPaths::resolve(Some(dir.to_string_lossy().as_ref()));

        // Forwarded cross-process UI request (second launch / tray activation
        // while this window is already open): switch/focus this window.
        // A wake from the runtime is either a snapshot change or a forwarded
        // request, so read the request on a wake even when the mtime matches
        // (two requests can land within one filesystem timestamp tick).
        let req_mtime = file_mtime(&paths.ui_request);
        if req_mtime.is_some() && (woken || req_mtime != self.last_ui_request_mtime) {
            if let Some(req) = crate::shared::UiRequestFile::read(&paths.ui_request) {
                self.last_ui_request_mtime = req_mtime;
                let req = req.into_request();
                let label = ui_request_label(&req);
                self.shared
                    .log(&format!("ui child applying forwarded request: {label}"));
                self.shared.request_ui(req);
                // One-shot: remove it so a later UI open cannot replay a stale
                // request (the runtime also clears it on startup/child exit).
                let _ = std::fs::remove_file(&paths.ui_request);
                ctx.request_repaint();
            } else {
                self.shared
                    .log("ui child: could not read forwarded ui request");
            }
        }

        // Runtime snapshot (current app, hook/hotkey/pacing status).
        let rt_path = paths.config_dir.join("ui-runtime.json");
        let rt_mtime = file_mtime(&rt_path);
        if rt_mtime != self.last_runtime_mtime {
            self.last_runtime_mtime = rt_mtime;
            if let Some(rt) = crate::shared::RuntimeFile::read(&rt_path) {
                crate::runtime::apply_runtime_file(&self.shared, &rt);
            }
        }

        // Settings written by the runtime (tray left-click, hotkey toggle).
        let set_mtime = file_mtime(&paths.settings);
        if set_mtime != self.last_settings_mtime && !self.client_dirty {
            // Missing file or transient read error: keep our state and leave
            // `last_settings_mtime` unchanged so the next poll retries.
            if let Some(loaded) = crate::config::load_settings_for_poll(&paths.settings, &paths) {
                self.last_settings_mtime = set_mtime;
                // Disk is the new merge base for subsequent UI edits.
                self.client_base = Some(loaded.settings.clone());
                let changed = {
                    let mut inner = self.shared.lock();
                    let changed =
                        inner.settings != loaded.settings || inner.write_lock != loaded.write_lock;
                    inner.settings = loaded.settings;
                    inner.write_lock = loaded.write_lock;
                    self.language = inner.settings.language.clone();
                    self.theme_pref = inner.settings.theme;
                    changed
                };
                if changed {
                    self.reset_client_save_state();
                    self.shared.log("ui child loaded settings from runtime");
                    ctx.request_repaint();
                }
            }
        }

        // Live stats refresh while the UI is open (runtime saves stats.json
        // atomically; local reset still shows zero immediately and gets the
        // runtime's persisted zero on the next poll).
        let stats_mtime = file_mtime(&paths.stats);
        if stats_mtime.is_some() && stats_mtime != self.last_stats_mtime {
            if let Ok(text) = std::fs::read_to_string(&paths.stats) {
                if let Ok(stats) =
                    serde_json::from_str::<smoothscroll_core::stats::DailyStats>(&text)
                {
                    let today = platform::local_date_string();
                    let stats = normalize_daily_stats(stats, &today);
                    self.last_stats_mtime = stats_mtime;
                    self.shared.replace_stats(stats);
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Reset today's stats locally and, in the on-demand UI child, ask the
    /// runtime (the only `stats.json` writer) to clear and persist them so the
    /// reset is not overwritten by the runtime's next stats save.
    pub fn reset_stats_from_ui(&mut self) -> bool {
        self.shared.reset_stats();
        if !self.direct_save {
            return true;
        }
        let path = { self.shared.lock().config_dir.join("stats-reset.request") };
        let now = SmoothApp::now_unix_ms();
        match crate::config::write_file_atomic(&path, now.to_string().as_bytes()) {
            Ok(()) => {
                // Ask the runtime to consume the request right away (it owns
                // stats.json); the 300 ms file poll is the fallback.
                platform::signal_main_wake();
                self.shared.log("ui child requested stats reset");
                true
            }
            Err(err) => {
                self.shared
                    .log(&format!("ui child failed to request stats reset: {err}"));
                self.push_toast(
                    format!("{}: {err}", self.t("native.save_failed")),
                    ToastKind::Error,
                );
                false
            }
        }
    }

    /// Flush pending edits and ask the tray runtime to quit, then close the
    /// window. The runtime owns the tray process; posting the messages closes
    /// both the runtime and this child.
    pub fn request_quit(&mut self, ctx: &egui::Context) {
        self.quit_requested = true;
        if self.direct_save {
            self.flush_client_save();
            let config_dir = self.shared.lock().config_dir.clone();
            let paths =
                crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
            let instance = crate::config::tray_instance_key(&paths.config_dir);
            // Tray hosts only accept the cookieed message for this instance.
            if let Some(cookie) = crate::config::read_runtime_cookie(&paths) {
                let _ = platform::signal_runtime_quit_with_cookie_and_instance(cookie, &instance);
            }
            // The tray host also wakes the runtime via its event; signal
            // directly so a quit request is not lost if the tray is unhealthy.
            platform::signal_main_wake();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Surface runtime hotkey-registration errors once per distinct error.
    pub fn on_settings_external_change(&mut self) {
        // If the runtime updated the hotkey registration, surface errors once.
        let err = self.shared.lock().runtime.hotkey_error.clone();
        if err.is_some() && err != self.last_hotkey_error {
            if let Some(err) = &err {
                let msg = self.tf("native.hotkey_error", &[("error", err)]);
                self.push_toast(msg, ToastKind::Error);
            }
        }
        self.last_hotkey_error = err;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::logic::CLIENT_POLL_INTERVAL;

    #[test]
    fn named_wake_bypasses_the_220ms_poll_gate() {
        let last = Instant::now();
        // A runtime wake runs the file checks even right after a poll.
        assert!(client_poll_should_run(true, last, last));
        // Without a wake, checks stay paced by the 220 ms gate.
        assert!(!client_poll_should_run(false, last, last));
        assert!(!client_poll_should_run(
            false,
            last,
            last + Duration::from_millis(219)
        ));
        assert!(client_poll_should_run(
            false,
            last,
            last + Duration::from_millis(220)
        ));
    }

    #[test]
    fn idle_poll_fallback_is_one_second() {
        assert_eq!(CLIENT_IDLE_POLL_INTERVAL, Duration::from_millis(1000));
        assert_eq!(CLIENT_POLL_INTERVAL, Duration::from_millis(220));
        assert!(
            CLIENT_IDLE_POLL_INTERVAL > CLIENT_POLL_INTERVAL,
            "the idle fallback repaint must be slower than the 220 ms check gate"
        );
    }
}
