//! Background persistence worker for the egui frame thread (P2-5).
//!
//! Settings saves, backup exports, backup import parsing and unlock/reset
//! writes can block on the cross-process settings mutex (short bounded wait),
//! `sync_all()` fsync, rename retries or a slow/network path. They run on one
//! lazily-spawned worker thread instead of inside `App::logic` so the frame
//! loop (and the window) stays responsive while they are in flight.
//!
//! Design:
//! * A single worker thread processes jobs FIFO. Every job is self-contained
//!   (owned paths/settings snapshots) and knows nothing about `SmoothApp`;
//!   the frame thread sends it, keeps its in-flight flag set, and applies the
//!   returned [`PersistEvent`] on the next poll (the worker calls
//!   `Context::request_repaint()` after each event so the UI wakes promptly).
//! * FIFO ordering is part of the correctness argument for the UI state
//!   machine: a save started before an unlock/reset job completes (and its
//!   event is delivered) before that unlock/reset event, so the frame thread
//!   applies outcomes in the order the writes happened on disk.
//! * A panicking job is caught and reported as [`PersistEvent::Panicked`] with
//!   its [`JobKind`], so the in-flight flag is always cleared instead of
//!   wedging the save/unlock UI.
//! * Closing the window does not rely on this worker: `sync.rs` drains the
//!   bounded queue and then runs the bounded synchronous flush path.

use eframe::egui;
use smoothscroll_core::settings::AppSettings;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use crate::config::{AppPaths, SettingsSaveOutcome};

/// Kind of background persistence job: used to attribute failures/panics to
/// the right in-flight flag and to log them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Save,
    Export,
    ImportParse,
    UnlockKeep,
    Reset,
}

/// Blocking persistence operation executed on the worker thread.
pub enum PersistJob {
    /// Debounced settings save: under the settings lock reload the latest disk
    /// settings, merge `base -> edited`, sanitize and atomically save.
    Save {
        paths: AppPaths,
        base: AppSettings,
        edited: AppSettings,
    },
    /// Backup export: create parent directories and atomically write `settings`
    /// to `path`.
    Export {
        path: PathBuf,
        settings: AppSettings,
    },
    /// Backup import: size-check and parse the selected file (no writes).
    ImportParse { path: PathBuf },
    /// "Keep current & unlock": under the settings lock re-classify the disk
    /// state and either adopt a clean file, merge+save pending local edits onto
    /// it, or save the in-memory settings for a missing/still-locked file.
    UnlockKeep {
        paths: AppPaths,
        base: AppSettings,
        edited: AppSettings,
        pending_dirty: bool,
    },
    /// Reset to defaults under the settings lock and save `fresh`.
    Reset { paths: AppPaths, fresh: AppSettings },
}

impl PersistJob {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Save { .. } => JobKind::Save,
            Self::Export { .. } => JobKind::Export,
            Self::ImportParse { .. } => JobKind::ImportParse,
            Self::UnlockKeep { .. } => JobKind::UnlockKeep,
            Self::Reset { .. } => JobKind::Reset,
        }
    }
}

/// Outcome of a "Keep current & unlock" job.
#[derive(Debug)]
pub enum UnlockKeepOutcome {
    /// The disk file was clean and there were no pending local edits: adopt it
    /// (`signature` is the file signature read under the settings lock).
    Adopted {
        settings: AppSettings,
        signature: Option<u64>,
    },
    /// Pending local edits were merged onto the clean disk state and saved (or
    /// the in-memory settings were saved for a missing/still-locked file).
    Saved {
        settings: AppSettings,
        signature: Option<u64>,
    },
    /// The settings lock was busy within the short dialog budget; nothing was
    /// read or written and the pending state is untouched.
    Busy,
    /// Reading/writing failed; pending state is untouched.
    Failed(String),
}

/// Outcome of a reset-to-defaults job.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "the saved settings snapshot is returned by value to avoid extra copying"
)]
pub enum ResetOutcome {
    Saved {
        settings: AppSettings,
        signature: Option<u64>,
    },
    Busy,
    Failed(String),
}

/// Event delivered back to the egui frame thread.
#[allow(
    clippy::large_enum_variant,
    reason = "events carry full settings snapshots by value so the frame thread can apply them without reloading from disk"
)]
pub enum PersistEvent {
    /// Save outcome plus the exact edited snapshot the job was built from. The
    /// frame thread needs it to tell "newer local edits arrived while saving"
    /// apart from "the merge pulled non-UI fields (runtime toggle / repaired
    /// file) from disk" — see `ui::logic::save_commit_plan` (audit P1-A).
    Save {
        edited: AppSettings,
        result: Result<SettingsSaveOutcome, std::io::Error>,
    },
    Export {
        path: PathBuf,
        result: Result<(), String>,
    },
    ImportParsed {
        path: PathBuf,
        result: Result<AppSettings, String>,
    },
    UnlockKeep(UnlockKeepOutcome),
    Reset(ResetOutcome),
    /// A job panicked; the frame thread clears the matching in-flight flag and
    /// surfaces a failure instead of waiting forever.
    Panicked(JobKind),
}

fn run_job(job: PersistJob) -> PersistEvent {
    match job {
        PersistJob::Save {
            paths,
            base,
            edited,
        } => {
            // Keep the edited snapshot to hand back with the outcome; the
            // merge closure consumes the job's copy.
            let edited_snapshot = edited.clone();
            let outcome = crate::config::update_settings_timeout(
                &paths,
                &base,
                |latest| {
                    *latest = crate::config::merge_settings_diff(&base, &edited, latest);
                },
                crate::ui::logic::CLIENT_SAVE_LOCK_TIMEOUT,
            );
            PersistEvent::Save {
                edited: edited_snapshot,
                result: outcome,
            }
        }
        PersistJob::Export { path, settings } => {
            let result = (|| -> Result<(), String> {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("could not create directory: {e}"))?;
                    }
                }
                crate::config::save_settings(&path, &settings).map_err(|e| e.to_string())
            })();
            PersistEvent::Export { path, result }
        }
        PersistJob::ImportParse { path } => {
            // Re-validate on the worker too (the file may have been replaced
            // between the frame-thread check and the read): the size cap must
            // hold before `parse_imported_settings` reads the whole file.
            let result = match crate::ui::logic::validate_backup_import_path(&path) {
                Ok(()) => crate::config::parse_imported_settings(&path),
                Err(err) => Err(err),
            };
            PersistEvent::ImportParsed { path, result }
        }
        PersistJob::UnlockKeep {
            paths,
            base,
            edited,
            pending_dirty,
        } => PersistEvent::UnlockKeep(run_unlock_keep(&paths, &base, &edited, pending_dirty)),
        PersistJob::Reset { paths, fresh } => PersistEvent::Reset(run_reset(&paths, fresh)),
    }
}

fn run_unlock_keep(
    paths: &AppPaths,
    base: &AppSettings,
    edited: &AppSettings,
    pending_dirty: bool,
) -> UnlockKeepOutcome {
    let Some(_guard) = crate::config::SettingsLock::acquire_timeout(
        &paths.config_dir,
        crate::ui::dialogs::DIALOG_LOCK_TIMEOUT,
    ) else {
        return UnlockKeepOutcome::Busy;
    };
    match crate::ui::dialogs::classify_settings_for_unlock(&paths.settings) {
        crate::ui::dialogs::UnlockDiskState::Clean(disk) => {
            match crate::ui::logic::clean_unlock_action(true, pending_dirty) {
                crate::ui::logic::CleanUnlockAction::SavePendingEdits => {
                    // "Keep current & unlock" with edits queued while the lock
                    // was held: merge them onto the clean disk state and save
                    // under the settings lock instead of adopting disk and
                    // dropping them.
                    let mut merged = crate::config::merge_settings_diff(base, edited, &disk);
                    merged.sanitize();
                    match crate::config::save_settings(&paths.settings, &merged) {
                        Ok(()) => UnlockKeepOutcome::Saved {
                            settings: merged,
                            signature: crate::config::file_signature(&paths.settings),
                        },
                        Err(err) => UnlockKeepOutcome::Failed(err.to_string()),
                    }
                }
                crate::ui::logic::CleanUnlockAction::AdoptDisk => UnlockKeepOutcome::Adopted {
                    settings: disk,
                    signature: crate::config::file_signature(&paths.settings),
                },
            }
        }
        crate::ui::dialogs::UnlockDiskState::Missing
        | crate::ui::dialogs::UnlockDiskState::StillLocked => {
            match crate::config::save_settings(&paths.settings, edited) {
                Ok(()) => UnlockKeepOutcome::Saved {
                    settings: edited.clone(),
                    signature: crate::config::file_signature(&paths.settings),
                },
                Err(err) => UnlockKeepOutcome::Failed(err.to_string()),
            }
        }
    }
}

fn run_reset(paths: &AppPaths, fresh: AppSettings) -> ResetOutcome {
    let Some(_guard) = crate::config::SettingsLock::acquire_timeout(
        &paths.config_dir,
        crate::ui::dialogs::DIALOG_LOCK_TIMEOUT,
    ) else {
        return ResetOutcome::Busy;
    };
    match crate::config::save_settings(&paths.settings, &fresh) {
        Ok(()) => ResetOutcome::Saved {
            settings: fresh,
            signature: crate::config::file_signature(&paths.settings),
        },
        Err(err) => ResetOutcome::Failed(err.to_string()),
    }
}

/// Handle to the lazily-spawned persistence worker thread.
///
/// The worker is created on the first [`Self::send`]; the frame thread polls
/// with [`Self::try_recv`] (or blocks in [`Self::recv_timeout`] only while
/// draining on window close). `pending` counts jobs sent whose event has not
/// been consumed yet.
pub struct PersistWorker {
    wake: egui::Context,
    event_tx: Option<Sender<PersistEvent>>,
    event_rx: Receiver<PersistEvent>,
    job_tx: Option<Sender<PersistJob>>,
    pending: usize,
}

impl PersistWorker {
    pub fn new(wake: egui::Context) -> Self {
        // The event channel exists from the start so `event_rx` needs no
        // reassignment when the thread spawns; the sender half is moved into
        // the worker thread on first use.
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            wake,
            event_tx: Some(event_tx),
            event_rx,
            job_tx: None,
            pending: 0,
        }
    }

    /// Number of sent jobs whose event has not been consumed yet (including a
    /// job still executing on the worker).
    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Queue `job` for background execution. Returns `false` when the worker
    /// thread could not be started or has exited; callers then fall back to the
    /// bounded synchronous path (or report an error) rather than losing the
    /// operation. Spawns the worker thread on the first successful call.
    pub fn send(&mut self, job: PersistJob) -> bool {
        if self.job_tx.is_none() {
            let Some(event_tx) = self.event_tx.take() else {
                return false;
            };
            let (job_tx, job_rx) = mpsc::channel::<PersistJob>();
            let wake = self.wake.clone();
            let spawned = thread::Builder::new()
                .name("smoothscroll-persist".to_owned())
                .spawn(move || {
                    while let Ok(job) = job_rx.recv() {
                        let kind = job.kind();
                        let event =
                            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                run_job(job)
                            })) {
                                Ok(event) => event,
                                Err(_) => PersistEvent::Panicked(kind),
                            };
                        if event_tx.send(event).is_err() {
                            break;
                        }
                        // Wake the egui frame loop promptly so the outcome is
                        // applied (and toasts/busy state settle) without waiting
                        // for the 1 s idle fallback.
                        wake.request_repaint();
                    }
                });
            if spawned.is_err() {
                // The closure (and its event sender) was dropped, so the event
                // receiver is disconnected; keep `job_tx` unset so later sends
                // fail fast and callers use the synchronous fallback.
                return false;
            }
            self.job_tx = Some(job_tx);
        }
        let Some(tx) = self.job_tx.as_ref() else {
            return false;
        };
        if tx.send(job).is_ok() {
            self.pending += 1;
            true
        } else {
            false
        }
    }

    /// Non-blocking poll for the next completed job event.
    pub fn try_recv(&mut self) -> Option<PersistEvent> {
        match self.event_rx.try_recv() {
            Ok(event) => {
                self.pending = self.pending.saturating_sub(1);
                Some(event)
            }
            Err(_) => None,
        }
    }

    /// Wait up to `timeout` for the next completed job event. Only used by the
    /// bounded close-drain path ([`crate::ui::sync`]).
    pub fn recv_timeout(&mut self, timeout: Duration) -> Option<PersistEvent> {
        match self.event_rx.recv_timeout(timeout) {
            Ok(event) => {
                self.pending = self.pending.saturating_sub(1);
                Some(event)
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoothscroll_core::settings::AppSettings;
    use std::time::Instant;

    fn temp_paths(tag: &str) -> (PathBuf, AppPaths) {
        let dir =
            std::env::temp_dir().join(format!("smoothscroll-persist-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let paths = AppPaths::resolve(Some(dir.to_string_lossy().as_ref()));
        (dir, paths)
    }

    fn cleanup(dir: &std::path::Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    fn next_event(worker: &mut PersistWorker, timeout_ms: u64) -> PersistEvent {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let now = Instant::now();
            assert!(now < deadline, "timed out waiting for persist event");
            if let Some(event) = worker.recv_timeout(deadline - now) {
                return event;
            }
        }
    }

    /// The worker thread executes export + import-parse jobs off the frame
    /// thread and delivers their events in FIFO order; `pending` tracks
    /// uncollected events so the close drain knows when it is idle.
    #[test]
    fn worker_runs_export_and_import_parse_in_order() {
        let (dir, _paths) = temp_paths("worker-roundtrip");
        let export_path = dir.join("backups").join("nested").join("export.json");
        let settings = AppSettings {
            enabled: false,
            step_size_px: 123.0,
            ..AppSettings::default()
        };
        let mut worker = PersistWorker::new(egui::Context::default());

        assert!(worker.send(PersistJob::Export {
            path: export_path.clone(),
            settings: settings.clone(),
        }));
        assert!(
            worker.send(PersistJob::ImportParse {
                path: export_path.clone(),
            }),
            "second send reuses the spawned worker"
        );
        assert_eq!(worker.pending(), 2, "two uncollected events");

        match next_event(&mut worker, 5_000) {
            PersistEvent::Export { path, result } => {
                assert_eq!(path, export_path);
                assert_eq!(result, Ok(()));
            }
            _ => panic!("expected Export event first (FIFO)"),
        }
        assert!(export_path.is_file(), "export creates parents and file");
        assert_eq!(worker.pending(), 1);

        match next_event(&mut worker, 5_000) {
            PersistEvent::ImportParsed { path, result } => {
                assert_eq!(path, export_path);
                let parsed = result.expect("exported backup parses");
                assert!(!parsed.enabled);
                assert_eq!(parsed.step_size_px, 123.0);
            }
            _ => panic!("expected ImportParsed event second (FIFO)"),
        }
        assert_eq!(worker.pending(), 0);
        cleanup(&dir);
    }

    /// Import parse failures come back as `Err` on the event, never as a panic,
    /// and the size guard still holds inside the worker.
    #[test]
    fn worker_import_parse_reports_errors() {
        let (dir, _paths) = temp_paths("worker-import-err");
        let _ = &_paths;
        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{ not json").expect("write bad file");
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::ImportParse { path: bad.clone() }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::ImportParsed { path, result } => {
                assert_eq!(path, bad);
                assert!(result.is_err());
            }
            _ => panic!("expected ImportParsed"),
        }
        cleanup(&dir);
    }

    /// Save job merges the UI diff (`base -> edited`) onto the latest disk state
    /// and reports the signature computed from the written file — the same
    /// semantics as the synchronous `update_settings_timeout` path, just off
    /// the frame thread. The event also hands back the exact edited snapshot
    /// the job was built from (pre-merge), so the frame thread can distinguish
    /// newer local edits from fields the merge pulled in from disk (P1-A).
    #[test]
    fn worker_save_merges_onto_latest_disk_and_returns_signature() {
        let (dir, paths) = temp_paths("worker-save-merge");
        let disk = AppSettings {
            enabled: false, // runtime toggled smoothing off meanwhile
            step_size_px: 300.0,
            ..AppSettings::default()
        };
        crate::config::save_settings(&paths.settings, &disk).expect("seed disk settings");

        let base = AppSettings::default();
        let edited = AppSettings {
            step_size_px: 123.0, // the only UI edit (base -> edited)
            ..AppSettings::default()
        };
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::Save {
            paths: paths.clone(),
            base,
            edited,
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::Save {
                edited: edited_snapshot,
                result:
                    Ok(SettingsSaveOutcome::Saved {
                        settings,
                        signature,
                    }),
            } => {
                // The snapshot is the pre-merge UI state (enabled still true,
                // only the step edit), not the merged result.
                assert!(edited_snapshot.enabled, "edited snapshot is pre-merge");
                assert_eq!(edited_snapshot.step_size_px, 123.0);
                assert!(!settings.enabled, "runtime toggle preserved by merge");
                assert_eq!(settings.step_size_px, 123.0, "UI edit applied");
                assert_eq!(
                    Some(signature),
                    crate::config::file_signature(&paths.settings),
                    "signature returned for the bytes written"
                );
                let text = std::fs::read_to_string(&paths.settings).expect("read saved");
                let on_disk: AppSettings = serde_json::from_str(&text).expect("parse saved");
                assert!(!on_disk.enabled);
                assert_eq!(on_disk.step_size_px, 123.0);
            }
            _ => panic!("expected Saved outcome"),
        }
        cleanup(&dir);
    }

    /// The Save event carries the pre-merge edited snapshot even when the merge
    /// changed fields the UI did not touch (the case P1-A needs to detect).
    #[test]
    fn worker_save_event_returns_the_edited_snapshot_it_was_built_from() {
        let (dir, paths) = temp_paths("worker-save-snapshot");
        // Disk: runtime toggled enabled off + external theme change.
        let disk = AppSettings {
            enabled: false,
            theme: smoothscroll_core::settings::Theme::Dark,
            ..AppSettings::default()
        };
        crate::config::save_settings(&paths.settings, &disk).expect("seed disk settings");
        let base = AppSettings::default();
        let edited = AppSettings {
            step_size_px: 77.0,
            ..AppSettings::default()
        };
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::Save {
            paths: paths.clone(),
            base,
            edited,
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::Save {
                edited: edited_snapshot,
                result: Ok(SettingsSaveOutcome::Saved { settings, .. }),
            } => {
                // The snapshot is what the UI sent: defaults + step edit, i.e.
                // enabled=true and theme=System (the pre-merge values).
                assert!(edited_snapshot.enabled);
                assert_eq!(
                    edited_snapshot.theme,
                    smoothscroll_core::settings::Theme::System
                );
                assert_eq!(edited_snapshot.step_size_px, 77.0);
                // The merged write kept the disk's non-UI fields.
                assert!(!settings.enabled);
                assert_eq!(settings.theme, smoothscroll_core::settings::Theme::Dark);
                assert_eq!(settings.step_size_px, 77.0);
            }
            _ => panic!("expected Save event"),
        }
        cleanup(&dir);
    }

    /// "Keep current & unlock": a clean disk file is adopted when nothing is
    /// pending; pending local edits are merged onto it and saved; a missing
    /// file saves the in-memory settings. Each outcome carries the signature
    /// read under the settings lock.
    #[test]
    fn worker_unlock_keep_adopts_merges_or_saves() {
        // -- clean disk, no pending edits -> Adopted ---------------------------------
        let (dir, paths) = temp_paths("worker-unlock-adopt");
        let disk = AppSettings {
            step_size_px: 300.0,
            ..AppSettings::default()
        };
        crate::config::save_settings(&paths.settings, &disk).expect("seed disk");
        let base = AppSettings::default();
        let edited = AppSettings {
            step_size_px: 123.0,
            ..AppSettings::default()
        };
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::UnlockKeep {
            paths: paths.clone(),
            base: base.clone(),
            edited: edited.clone(),
            pending_dirty: false,
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::UnlockKeep(UnlockKeepOutcome::Adopted {
                settings,
                signature,
            }) => {
                assert_eq!(settings.step_size_px, 300.0, "clean disk state adopted");
                assert_eq!(signature, crate::config::file_signature(&paths.settings));
            }
            _ => panic!("expected Adopted"),
        }
        cleanup(&dir);

        // -- clean disk, pending edits -> merge + save ------------------------------
        let (dir, paths) = temp_paths("worker-unlock-merge");
        let disk = AppSettings {
            enabled: false,
            step_size_px: 300.0,
            ..AppSettings::default()
        };
        crate::config::save_settings(&paths.settings, &disk).expect("seed disk");
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::UnlockKeep {
            paths: paths.clone(),
            base,
            edited,
            pending_dirty: true,
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::UnlockKeep(UnlockKeepOutcome::Saved {
                settings,
                signature,
            }) => {
                assert!(!settings.enabled, "clean disk field preserved");
                assert_eq!(settings.step_size_px, 123.0, "pending edit merged");
                assert_eq!(signature, crate::config::file_signature(&paths.settings));
                let on_disk: AppSettings =
                    serde_json::from_str(&std::fs::read_to_string(&paths.settings).expect("read"))
                        .expect("parse");
                assert_eq!(on_disk.step_size_px, 123.0);
            }
            _ => panic!("expected Saved (merge)"),
        }
        cleanup(&dir);

        // -- missing disk file -> save in-memory settings ---------------------------
        let (dir, paths) = temp_paths("worker-unlock-missing");
        let mut worker = PersistWorker::new(egui::Context::default());
        let memory = AppSettings {
            step_size_px: 456.0,
            ..AppSettings::default()
        };
        assert!(worker.send(PersistJob::UnlockKeep {
            paths: paths.clone(),
            base: AppSettings::default(),
            edited: memory,
            pending_dirty: false,
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::UnlockKeep(UnlockKeepOutcome::Saved { settings, .. }) => {
                assert_eq!(settings.step_size_px, 456.0);
                assert!(paths.settings.is_file(), "missing file recreated");
            }
            _ => panic!("expected Saved (missing file)"),
        }
        cleanup(&dir);
    }

    /// Reset job writes the prepared defaults snapshot and returns it with the
    /// signature computed under the settings lock.
    #[test]
    fn worker_reset_saves_fresh_snapshot() {
        let (dir, paths) = temp_paths("worker-reset");
        let fresh = AppSettings {
            language: "zh".to_owned(),
            onboarding_completed_at: Some(123),
            enabled: false,
            step_size_px: 77.0,
            ..AppSettings::default()
        };
        let mut worker = PersistWorker::new(egui::Context::default());
        assert!(worker.send(PersistJob::Reset {
            paths: paths.clone(),
            fresh: fresh.clone(),
        }));
        match next_event(&mut worker, 5_000) {
            PersistEvent::Reset(ResetOutcome::Saved {
                settings,
                signature,
            }) => {
                assert_eq!(settings.step_size_px, 77.0);
                assert_eq!(settings.language, "zh");
                assert_eq!(signature, crate::config::file_signature(&paths.settings));
                let on_disk: AppSettings =
                    serde_json::from_str(&std::fs::read_to_string(&paths.settings).expect("read"))
                        .expect("parse");
                assert!(!on_disk.enabled);
                assert_eq!(on_disk.step_size_px, 77.0);
                assert_eq!(on_disk.onboarding_completed_at, Some(123));
            }
            _ => panic!("expected Reset Saved"),
        }
        cleanup(&dir);
    }
}
