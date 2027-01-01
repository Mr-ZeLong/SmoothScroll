//! UI-child sync: debounced direct saves, runtime→UI file polling and the
//! cross-process request/quit paths. Extracted from
//! `ui/mod.rs`; the pure state-machine helpers live in `ui/logic.rs` and are
//! unit-tested there.

use eframe::egui;
use smoothscroll_core::settings::AppSettings;
use smoothscroll_platform as platform;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::dialogs::{ConfirmAction, ConfirmState};
use super::jobs::{JobKind, PersistEvent, PersistJob};
use super::logic::{self, ui_request_label, CLIENT_SAVE_LOCK_TIMEOUT};
use super::{SmoothApp, ToastKind};
use crate::shared::Tab;

/// Idle fallback repaint interval for the UI child's runtime→UI file poll.
///
/// Runtime-originated changes (settings save/reload, `ui-runtime.json`
/// snapshot, forwarded request) signal the named UI wake
/// event and refresh immediately; this timer only bounds how long a missed
/// signal can go unnoticed. The 220 ms [`logic::CLIENT_POLL_INTERVAL`] still
/// gates the actual file checks when frames run for other reasons.
pub const CLIENT_IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1000);

/// Whether the UI child runs its runtime→UI file checks on this frame: a named
/// wake event (`woken`) bypasses the 220 ms poll gate so runtime-originated
/// changes apply on the very next frame, otherwise the gate paces checks. The
/// idle fallback repaint from [`CLIENT_IDLE_POLL_INTERVAL`] is what eventually
/// runs them when nothing else wakes the UI.
fn client_poll_should_run(woken: bool, last_poll: Instant, now: Instant) -> bool {
    woken || logic::client_poll_due(last_poll, now)
}

impl SmoothApp {
    /// Mark the direct-save settings dirty after a UI edit. A fresh edit gets a
    /// fresh debounce window even if the previous save attempt is still in
    /// backoff.
    ///
    /// A write-locked settings file does NOT drop the edit: dirty is kept (so
    /// "Keep current & unlock" and a later lock release can persist it) while
    /// the save driver refuses to write. The first edit of a locked episode
    /// raises one explicit "not saved, writes are locked" error and queues any
    /// success toast until the edit is persisted, so edits never silently
    /// vanish behind a "Saved" toast.
    pub(crate) fn mark_client_dirty(&mut self) {
        if !self.direct_save {
            return;
        }
        let locked = self.shared.lock().write_lock.is_some();
        match logic::client_edit_policy(self.direct_save, locked, self.locked_edit_notified) {
            logic::ClientEditPolicy::PreviewOnly => {}
            logic::ClientEditPolicy::Save => {
                self.locked_edit_notified = false;
                self.client_dirty = true;
                self.client_dirty_since = Some(Instant::now());
                self.client_retry_at = None;
            }
            logic::ClientEditPolicy::SaveLocked { notify } => {
                self.client_dirty = true;
                self.client_dirty_since = Some(Instant::now());
                self.client_retry_at = None;
                if notify {
                    self.locked_edit_notified = true;
                    self.notify_locked_save_blocked();
                }
            }
        }
    }

    /// One-per-episode error for an edit that cannot be saved because settings
    /// writes are locked. Success toasts stay deferred until persistence.
    fn notify_locked_save_blocked(&mut self) {
        let msg = format!(
            "{}: {}",
            self.t("native.save_failed"),
            self.t("native.write_locked")
        );
        self.push_toast(msg, ToastKind::Error);
    }

    /// Clear the dirty/retry bookkeeping after a committed save, an unlock that
    /// adopted disk state, or a runtime-originated settings reload. Queued
    /// success toasts are either released by the caller before this reset
    /// (committed save/unlock) or dropped here (edits discarded).
    pub(crate) fn reset_client_save_state(&mut self) {
        self.client_dirty = false;
        self.client_save_failures = 0;
        self.client_dirty_since = None;
        self.client_retry_at = None;
        self.pending_success_toasts.clear();
        self.locked_edit_notified = false;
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

    /// Apply completed background persistence jobs (save outcome, export,
    /// import parse, unlock/reset results) on the frame thread. Called at the
    /// start of `logic` and while draining on window close.
    pub fn poll_persist_events(&mut self) {
        while let Some(event) = self.jobs.try_recv() {
            self.apply_persist_event(event);
        }
    }

    fn apply_persist_event(&mut self, event: PersistEvent) {
        match event {
            PersistEvent::Save { edited, result } => {
                self.save_in_flight = false;
                self.apply_save_outcome(&edited, result);
            }
            PersistEvent::Export { path, result } => {
                self.export_busy = false;
                self.finish_export(path, result);
            }
            PersistEvent::ImportParsed { path, result } => {
                self.import_busy = false;
                self.finish_import(path, result);
            }
            PersistEvent::UnlockKeep(outcome) => {
                self.unlock_in_flight = false;
                self.finish_unlock_keep(outcome);
            }
            PersistEvent::Reset(outcome) => {
                self.unlock_in_flight = false;
                self.finish_reset(outcome);
            }
            PersistEvent::Panicked(kind) => self.handle_persist_panic(kind),
        }
    }

    /// Drive the debounced direct save from the frame loop: start the background
    /// save when the debounce/backoff elapsed, schedule the next wake, or wait
    /// for an in-flight save. The actual lock wait/read/merge/fsync/rename run on
    /// the persistence worker (P2-5), never on the egui frame thread.
    ///
    /// While the settings file is write-locked, or an unlock/reset job is in
    /// flight, pending edits are held without saving or spinning frames; the
    /// lock release / unlock completion re-enters the driver.
    pub fn drive_client_save(&mut self, ctx: &egui::Context) {
        if !self.direct_save || !self.client_dirty {
            return;
        }
        let locked = self.shared.lock().write_lock.is_some();
        match logic::client_save_driver(
            self.direct_save,
            self.client_dirty,
            locked || self.unlock_in_flight,
            self.save_in_flight,
            Instant::now(),
            self.client_dirty_since,
            self.client_retry_at,
        ) {
            logic::ClientSaveDriver::Idle
            | logic::ClientSaveDriver::InFlight
            | logic::ClientSaveDriver::Blocked => {}
            logic::ClientSaveDriver::SaveNow => self.start_async_save(),
            logic::ClientSaveDriver::Wait(wait) => ctx.request_repaint_after(wait),
        }
    }

    /// Snapshot the inputs for a save job and hand it to the worker. Falls back
    /// to the bounded synchronous save when the worker cannot be started.
    fn start_async_save(&mut self) {
        if self.save_in_flight || self.unlock_in_flight {
            return;
        }
        let (edited, dir, locked) = {
            let inner = self.shared.lock();
            (
                inner.settings.clone(),
                inner.config_dir.clone(),
                inner.write_lock.is_some(),
            )
        };
        if locked {
            return;
        }
        let base = self.client_base.clone().unwrap_or_else(|| edited.clone());
        let paths = crate::config::AppPaths::resolve(Some(dir.to_string_lossy().as_ref()));
        self.save_in_flight = true;
        if !self.jobs.send(PersistJob::Save {
            paths,
            base,
            edited,
        }) {
            self.save_in_flight = false;
            // Worker unavailable: the bounded synchronous save still lands the
            // edit (and no second writer can be running, since save_in_flight is
            // false and the worker never started).
            self.flush_client_save();
        }
    }

    /// Apply a save outcome on the frame thread (shared by the background worker
    /// result and the synchronous close/fallback path).
    ///
    /// `edited_snapshot` is the shared-settings snapshot the save was built
    /// from. The worker's merged `saved` snapshot may contain fields the UI did
    /// not edit (a concurrent runtime `enabled` toggle, a repaired settings
    /// file); [`logic::save_commit_plan`] tells apart "only merged non-UI
    /// fields changed" (adopt `saved` verbatim, so those fields are kept) from
    /// "newer local edits arrived" (replay only their diff onto `saved`).
    fn apply_save_outcome(
        &mut self,
        edited_snapshot: &AppSettings,
        outcome: Result<crate::config::SettingsSaveOutcome, std::io::Error>,
    ) {
        match outcome {
            Ok(crate::config::SettingsSaveOutcome::Saved {
                settings,
                signature,
            }) => {
                // P2-9: the signature was computed under the settings lock for
                // the exact bytes written; never re-hash outside the lock.
                self.last_settings_sig = Some(signature);
                let current = self.shared.lock().settings.clone();
                match logic::save_commit_plan(edited_snapshot, &settings, &current) {
                    logic::SaveCommitPlan::Adopt { settings: adopted } => {
                        let enabled = adopted.enabled;
                        let language = adopted.language.clone();
                        let theme = adopted.theme;
                        {
                            let mut inner = self.shared.lock();
                            inner.settings = adopted.clone();
                            inner.write_lock = None;
                        }
                        // Apply the adopted locale before releasing the queued
                        // success toasts so they render in the dictionary now on
                        // screen (the merge may have pulled a language change).
                        self.sync_locale(&language);
                        self.theme_pref = theme;
                        let committed_toasts = self.pending_success_toasts.settle(true, &self.i18n);
                        self.client_base = Some(adopted);
                        self.reset_client_save_state();
                        for toast in committed_toasts {
                            self.push_toast(toast, ToastKind::Ok);
                        }
                        self.shared.log(&format!(
                            "ui child saved settings enabled={} (merged)",
                            enabled
                        ));
                        // Wake the tray runtime immediately so it reloads routing
                        // from the settings file we just wrote; the 300 ms file
                        // poll stays as a fallback if the event is unavailable.
                        platform::signal_main_wake();
                    }
                    logic::SaveCommitPlan::Replay { settings: replayed } => {
                        // Newer local edits arrived while the worker was saving.
                        // Replay only their diff onto the saved snapshot so the
                        // non-UI fields the merge pulled from disk (runtime
                        // toggle / repaired file) are kept in memory too; the
                        // saved snapshot becomes the new merge base and the
                        // replayed state stays dirty until the follow-up save
                        // commits (queued toasts keep waiting for that commit).
                        let language = replayed.language.clone();
                        let theme = replayed.theme;
                        {
                            let mut inner = self.shared.lock();
                            inner.settings = replayed;
                            inner.write_lock = None;
                        }
                        self.sync_locale(&language);
                        self.theme_pref = theme;
                        self.client_base = Some(settings);
                        // The save itself succeeded: clear the failure streak so
                        // the follow-up save is not delayed by a stale backoff.
                        self.client_save_failures = 0;
                        self.client_retry_at = None;
                        self.locked_edit_notified = false;
                        self.client_dirty = true;
                        if self.client_dirty_since.is_none() {
                            self.client_dirty_since = Some(Instant::now());
                        }
                        self.shared.log(
                            "ui child: settings changed while saving; replayed local edits onto saved snapshot",
                        );
                    }
                }
            }
            Ok(crate::config::SettingsSaveOutcome::WriteLocked { write_lock }) => {
                // The file on disk is corrupt/newer-schema. Keep the edits dirty
                // and success toasts queued (nothing is shown as saved); the
                // write-lock banner appears and "Keep current & unlock" merges
                // and persists these edits, or "Reset" discards them together
                // with the queued toasts. No retry loop runs while locked.
                self.shared.lock().write_lock = write_lock;
                self.client_retry_at = None;
                self.shared.log(
                    "ui child save blocked: settings file is write-locked; edits kept pending",
                );
                if !self.locked_edit_notified {
                    self.locked_edit_notified = true;
                    self.notify_locked_save_blocked();
                }
            }
            Err(err) => {
                self.record_client_save_failure(&err);
            }
        }
    }

    /// Persist settings synchronously from the UI child process. This is the
    /// bounded close/fallback path; normal debounced saves run on the
    /// persistence worker via [`Self::drive_client_save`]. Under the
    /// cross-process settings mutex, reload the latest disk settings and merge
    /// the UI's diff (`client_base` → current) onto them, so a runtime `enabled`
    /// toggle or other concurrent edit is preserved.
    pub fn flush_client_save(&mut self) {
        if !self.direct_save || !self.client_dirty || self.save_in_flight {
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
            // Still write-locked: keep the edits dirty and queued success
            // toasts pending; the unlock/poll paths re-enter the save driver.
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
        self.apply_save_outcome(&edited, outcome);
    }

    /// Finish background persistence jobs before the window closes / quits,
    /// within a bounded budget. FIFO completion is what keeps the synchronous
    /// close retry from racing a worker write; a worker that does not finish in
    /// time is logged and the caller avoids starting a concurrent writer.
    fn drain_persist_jobs_before_exit(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while self.jobs.pending() > 0 {
            let now = Instant::now();
            if now >= deadline {
                self.shared.log(&format!(
                    "ui child: {} background persistence job(s) still running on close",
                    self.jobs.pending()
                ));
                break;
            }
            match self.jobs.recv_timeout(deadline - now) {
                Some(event) => self.apply_persist_event(event),
                None => {
                    self.shared.log(&format!(
                        "ui child: background persistence drain ended with {} job(s) outstanding",
                        self.jobs.pending()
                    ));
                    break;
                }
            }
        }
        self.poll_persist_events();
    }

    /// Persist pending edits before the window closes / the app quits: first
    /// let in-flight background jobs finish (bounded), then run the bounded
    /// synchronous retry. A single attempt can fail on momentary settings-lock
    /// contention or a transient rename/antivirus failure; the normal path still
    /// performs one attempt with no delay.
    pub fn flush_client_save_before_exit(&mut self) {
        self.drain_persist_jobs_before_exit(Duration::from_millis(2000));
        if !self.direct_save || !self.client_dirty {
            return;
        }
        if self.save_in_flight || self.unlock_in_flight {
            // The worker is still writing (or holding the settings lock) past
            // the drain budget: never start a second concurrent writer; pending
            // edits cannot be flushed safely in the remaining close budget.
            self.shared.log(
                "ui child: background persistence still in flight on close; skipping concurrent sync flush",
            );
            return;
        }
        for attempt in 1..=3 {
            if self.shared.lock().write_lock.is_some() {
                // Write-locked: writing is refused until the user unlocks. The
                // edit was surfaced as an explicit locked error and no success
                // toast was shown; log so the loss is diagnosable.
                self.shared
                    .log("ui child: settings write-locked; pending edits not saved on close");
                return;
            }
            self.flush_client_save();
            if !self.client_dirty {
                return;
            }
            if self.shared.lock().write_lock.is_some() {
                self.shared
                    .log("ui child: settings write-locked; pending edits not saved on close");
                return;
            }
            if attempt < 3 {
                std::thread::sleep(Duration::from_millis(120));
            }
        }
        self.shared
            .log("ui child: settings still unsaved after close retries");
    }

    // -- Background backup export / import parse ----------------------------

    /// Start a background backup export to `path` (P2-5). The dialog's action
    /// buttons are disabled while `export_busy`; [`Self::finish_export`] applies
    /// the result (status line, toast, import-path prefill).
    pub fn start_export(&mut self, path: PathBuf, settings: AppSettings) {
        if self.export_busy {
            return;
        }
        self.export_busy = true;
        if !self.jobs.send(PersistJob::Export { path, settings }) {
            self.export_busy = false;
            self.finish_export(
                PathBuf::new(),
                Err("background worker unavailable".to_owned()),
            );
        }
    }

    /// Start a background backup import parse (P2-5). The file was already
    /// size/type-checked on the frame thread; the worker re-checks and parses,
    /// then [`Self::finish_import`] opens the confirmation modal on success.
    pub fn start_import_parse(&mut self, path: PathBuf) {
        if self.import_busy {
            return;
        }
        self.import_busy = true;
        if !self.jobs.send(PersistJob::ImportParse { path }) {
            self.import_busy = false;
            self.finish_import(
                PathBuf::new(),
                Err("background worker unavailable".to_owned()),
            );
        }
    }

    pub(crate) fn set_backup_status(&mut self, ok: bool, msg: &str) {
        if let Some(st) = self.backup.as_mut() {
            st.status = Some((ok, msg.to_owned()));
            st.seen_paths = (st.path_input.clone(), st.import_path.clone());
        }
    }

    fn finish_export(&mut self, path: PathBuf, result: Result<(), String>) {
        let path_display = path.to_string_lossy().into_owned();
        let still_matches = self
            .backup
            .as_ref()
            .is_some_and(|st| logic::backup_path_matches(&st.path_input, &path));
        match result {
            Ok(()) => {
                let msg = self.tf("native.export_ok", &[("path", path_display.as_str())]);
                if still_matches {
                    if let Some(st) = self.backup.as_mut() {
                        st.status = Some((true, msg.clone()));
                        // Prefill the import path only when it still holds the
                        // exported path target (the user may have edited either
                        // field while the export was running).
                        if st.path_input.trim() == path_display {
                            st.import_path = path_display.clone();
                        }
                        st.seen_paths = (st.path_input.clone(), st.import_path.clone());
                    }
                }
                self.push_toast(msg, ToastKind::Ok);
            }
            Err(err) => {
                let msg = self.tf("native.export_fail", &[("error", err.as_str())]);
                if still_matches {
                    self.set_backup_status(false, &msg);
                }
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    fn finish_import(&mut self, path: PathBuf, result: Result<AppSettings, String>) {
        match result {
            Ok(imported) => {
                let still_matches = self
                    .backup
                    .as_ref()
                    .is_some_and(|st| logic::backup_path_matches(&st.import_path, &path));
                if still_matches {
                    // Keep the backup dialog open underneath (as before); the
                    // confirm modal renders above it and the actual import
                    // applies the already-parsed snapshot without re-reading.
                    let body = self.t("backup.confirm_import");
                    self.confirm = Some(ConfirmState {
                        title: self.t("backup.import"),
                        body,
                        confirm_label: self.t("native.confirm"),
                        danger: false,
                        action: ConfirmAction::ImportBackup {
                            path,
                            settings: imported,
                        },
                    });
                } else {
                    self.shared.log(
                        "ui child: backup parsed after the dialog closed or path changed; discarded",
                    );
                }
            }
            Err(err) => {
                let msg = self.tf("native.import_fail", &[("error", err.as_str())]);
                let still_matches = self
                    .backup
                    .as_ref()
                    .is_some_and(|st| logic::backup_path_matches(&st.import_path, &path));
                if still_matches {
                    self.set_backup_status(false, &msg);
                }
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    /// Clear the flag for a job whose worker closure panicked and surface a
    /// failure instead of leaving the dialog/save driver stuck in-flight.
    fn handle_persist_panic(&mut self, kind: JobKind) {
        self.shared.log(&format!(
            "ui child: persistence worker job panicked ({kind:?}); clearing in-flight state"
        ));
        match kind {
            JobKind::Save => {
                self.save_in_flight = false;
                let err = std::io::Error::other("save worker panicked");
                self.record_client_save_failure(&err);
            }
            JobKind::Export => {
                self.export_busy = false;
                let msg = self.tf(
                    "native.export_fail",
                    &[("error", "background worker panicked")],
                );
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
            JobKind::ImportParse => {
                self.import_busy = false;
                let msg = self.tf(
                    "native.import_fail",
                    &[("error", "background worker panicked")],
                );
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
            JobKind::UnlockKeep | JobKind::Reset => {
                self.unlock_in_flight = false;
                let msg = self.tf(
                    "native.unlock_fail",
                    &[("error", "background worker panicked")],
                );
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    /// Apply navigation/window flags forwarded with a UI request (a second
    /// launch's `--tab`/`--scroll`/`--topmost`/`--no-auto-close`): switch the
    /// settings tab, arm the one-shot scroll offset and OR the window flags
    /// into the shared state before the request reaches `handle_requests`.
    fn apply_launch_options(&mut self, options: &crate::shared::UiLaunchOptions) {
        if let Some(tab) = &options.tab {
            self.tab = Tab::parse(tab);
        }
        if let Some(scroll) = options.scroll {
            if scroll > 0.0 {
                self.pending_scroll = Some(scroll);
            }
        }
        if options.topmost || options.no_auto_close {
            let mut inner = self.shared.lock();
            inner.topmost |= options.topmost;
            inner.no_auto_close |= options.no_auto_close;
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
        // including settings save/reload writes. This ~1 s timer bounds
        // missed-signal latency without waking the idle UI 4–5x/s; the 220 ms
        // check gate below still paces file checks on frames run for any other
        // reason (egui keeps the smallest requested delay).
        ctx.request_repaint_after(CLIENT_IDLE_POLL_INTERVAL);
        let now = Instant::now();
        // The runtime signals the named UI wake event when `ui-runtime.json`
        // changes, a UI request is forwarded, or a runtime-generated settings
        // write lands; consume that wake here so this frame refreshes the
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
        // while this window is already open): atomically claim the one-shot
        // request file (rename → read → remove) so a request arriving between
        // read and delete is neither lost nor replayed, and same-timestamp
        // rewrites are still seen without any mtime comparison.
        if paths.ui_request.is_file() {
            if let Some(file) = crate::shared::UiRequestFile::claim(&paths.ui_request) {
                let (req, options) = file.into_parts();
                let label = ui_request_label(&req);
                self.apply_launch_options(&options);
                if options.is_default() {
                    self.shared
                        .log(&format!("ui child applying forwarded request: {label}"));
                } else {
                    self.shared.log(&format!(
                        "ui child applying forwarded request: {label} options={options:?}"
                    ));
                }
                self.shared.request_ui(req);
                ctx.request_repaint();
            } else {
                self.shared
                    .log("ui child: forwarded ui request was unreadable; discarded");
            }
        }

        // R24a: a write-locked settings file that the user deletes to recover
        // is treated as "lock cleared" after a second consecutive poll with no
        // file, so a corrupt/newer-schema lock cannot keep UI edits blocked
        // until the next runtime toggle or restart. Any poll that sees the
        // file again resets the confirmation.
        let set_sig = crate::config::file_signature(&paths.settings);
        if set_sig.is_none() {
            if self.shared.lock().write_lock.is_some()
                && crate::config::missing_write_locked_confirmed(&paths.settings)
            {
                let cleared = {
                    let mut inner = self.shared.lock();
                    inner.write_lock.take().is_some()
                };
                if cleared {
                    self.shared.log(
                        "ui child: settings file deleted while write-locked; write lock cleared",
                    );
                    ctx.request_repaint();
                }
            }
        } else {
            crate::config::reset_missing_write_locked_confirmation(&paths.settings);
        }

        // A write-locked file that becomes clean again (user restored or
        // replaced it) must release the lock even if the restored bytes have
        // the exact same signature as the locked file. Always classify while
        // locked instead of gating on `set_sig != last_settings_sig`.
        let locked = self.shared.lock().write_lock.is_some();
        if write_locked_file_needs_classification(locked, set_sig) {
            if let Some(loaded) = crate::config::load_settings_for_poll(&paths.settings, &paths) {
                if loaded.write_lock.is_none() {
                    self.last_settings_sig = set_sig;
                    self.locked_edit_notified = false;
                    if self.client_dirty {
                        // Pending edits are held: clear the lock so the save
                        // driver merges them onto the now-valid disk state.
                        {
                            let mut inner = self.shared.lock();
                            inner.write_lock = None;
                        }
                        self.shared.log(
                            "ui child: write-locked settings file is clean again; saving pending edits",
                        );
                        ctx.request_repaint();
                    } else {
                        // No pending edits: adopt the restored clean file.
                        self.client_base = Some(loaded.settings.clone());
                        let (changed, language, theme) = {
                            let mut inner = self.shared.lock();
                            let changed =
                                inner.settings != loaded.settings || inner.write_lock.is_some();
                            inner.settings = loaded.settings;
                            inner.write_lock = None;
                            (
                                changed,
                                inner.settings.language.clone(),
                                inner.settings.theme,
                            )
                        };
                        self.sync_locale(&language);
                        self.theme_pref = theme;
                        if changed {
                            self.reset_client_save_state();
                            self.shared.log(
                                "ui child: write-locked settings file is clean again; adopted disk state",
                            );
                            ctx.request_repaint();
                        }
                    }
                }
            }
        }

        // Runtime snapshot (current app, hook/hotkey/pacing status).
        let rt_path = paths.config_dir.join("ui-runtime.json");
        let rt_sig = crate::config::file_signature(&rt_path);
        if rt_sig != self.last_runtime_sig {
            self.last_runtime_sig = rt_sig;
            if let Some(rt) = crate::shared::RuntimeFile::read(&rt_path) {
                crate::runtime::apply_runtime_file(&self.shared, &rt);
            }
        }

        // Settings written by the runtime (tray left-click, hotkey toggle).
        // Content signature, not mtime: coarse-timestamp filesystems and
        // same-tick rewrites can keep the mtime unchanged.
        if set_sig != self.last_settings_sig && !self.client_dirty {
            // Missing file or transient read error: keep our state and leave
            // `last_settings_sig` unchanged so the next poll retries.
            if let Some(loaded) = crate::config::load_settings_for_poll(&paths.settings, &paths) {
                self.last_settings_sig = set_sig;
                // Disk is the new merge base for subsequent UI edits.
                self.client_base = Some(loaded.settings.clone());
                let (changed, language, theme) = {
                    let mut inner = self.shared.lock();
                    let changed =
                        inner.settings != loaded.settings || inner.write_lock != loaded.write_lock;
                    inner.settings = loaded.settings;
                    inner.write_lock = loaded.write_lock;
                    (
                        changed,
                        inner.settings.language.clone(),
                        inner.settings.theme,
                    )
                };
                // Apply the persisted language to the live dictionary even when
                // `changed` is false: the `self.language` mirror may already have
                // been updated without the dictionary following.
                self.sync_locale(&language);
                self.theme_pref = theme;
                if changed {
                    self.reset_client_save_state();
                    self.shared.log("ui child loaded settings from runtime");
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Flush pending edits and ask the tray runtime to quit, then close the
    /// window. The runtime owns the tray process; posting the messages closes
    /// both the runtime and this child.
    pub fn request_quit(&mut self, ctx: &egui::Context) {
        self.quit_requested = true;
        // Drain in-flight background jobs and flush pending edits first (the
        // drain runs in previews too, where an export/import-parse may be
        // running but no settings flush is needed).
        self.flush_client_save_before_exit();
        if self.direct_save {
            let config_dir = self.shared.lock().config_dir.clone();
            let paths =
                crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
            let instance = crate::config::tray_instance_key(&paths.config_dir);
            // Tray hosts only accept the cookieed message for this instance.
            // If the cookie is missing/stale or the tray host does not accept
            // the message, leave a one-shot marker the runtime checks on its
            // next loop iteration, so "Quit SmoothScroll" cannot leave the
            // runtime alive in the tray.
            let mut posted = false;
            if let Some(cookie) = crate::config::read_runtime_cookie(&paths) {
                posted = platform::signal_runtime_quit_with_cookie_and_instance(cookie, &instance);
            }
            if !posted {
                match crate::config::write_file_atomic_nodurable(
                    &paths.config_dir.join("quit-request"),
                    b"1",
                ) {
                    Ok(()) => self
                        .shared
                        .log("ui child: quit marker written (tray signal unavailable)"),
                    Err(err) => self
                        .shared
                        .log(&format!("ui child: quit marker write failed: {err}")),
                }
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

/// While a write lock is active and a settings file exists, classify it on
/// every poll regardless of whether its content signature changed: a restored
/// byte-identical clean file keeps the same signature as the locked file.
fn write_locked_file_needs_classification(locked: bool, file_sig: Option<u64>) -> bool {
    locked && file_sig.is_some()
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
    #[test]
    fn write_locked_file_is_classified_even_with_identical_signature() {
        let sig = Some(0xdead_beef_u64);
        // Same signature as the locked file must still trigger classification
        // (restoring a byte-identical clean file clears the lock).
        assert!(write_locked_file_needs_classification(true, sig));
        assert!(write_locked_file_needs_classification(true, Some(1)));
        // Missing file is handled by the delete-recovery branch.
        assert!(!write_locked_file_needs_classification(true, None));
        // No lock: regular reload path uses signature comparison.
        assert!(!write_locked_file_needs_classification(false, sig));
    }
}
