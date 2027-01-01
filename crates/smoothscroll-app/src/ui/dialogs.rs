//! Modal dialogs, onboarding wizard, profile editor/assignment. The pure A/B
//! motion simulation lives in `ui/logic.rs` and is re-exported here.

use eframe::egui::{
    self, Align, Align2, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    Ui, Vec2,
};
use smoothscroll_core::settings::{
    canonical_process_key, display_process_name, AppSettings, EasingMode, ScrollProfile,
    ShiftWheelBehavior, WheelOutputMode, ALL_MONITORS, DEFAULT_STYLE_ACCELERATION_MAX,
    DEFAULT_STYLE_ANIMATION_MS, DEFAULT_STYLE_MAX_VELOCITY, DEFAULT_STYLE_STEP_PX,
    DEFAULT_STYLE_TAIL_RATIO, PROFILE_DISABLED,
};
use smoothscroll_platform as platform;
use smoothscroll_platform::RunningApp;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::theme::{bold_font, regular_font};
use super::widgets as w;
use super::{SmoothApp, ToastKind};
use crate::shared::Tab;

use super::jobs::{PersistJob, ResetOutcome, UnlockKeepOutcome};
use super::logic::cached_running_apps;
pub use super::logic::{AbState, DemoScenario};

// Per-dialog rendering lives in child modules; state types and the top-level
// `SmoothApp` entry points stay in this module.
mod assign;
mod backup;
mod confirm;
mod excluded;
mod onboarding;
mod profile_editor;

/// Short settings-lock wait for explicit unlock/reset actions so the frame
/// thread never stalls for the full 5 s startup budget; on timeout the user gets
/// an error toast and can retry.
pub(crate) const DIALOG_LOCK_TIMEOUT: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------------------
// Onboarding
// ---------------------------------------------------------------------------

pub struct OnboardingState {
    pub step: u8,
    pub scroll_px: f32,
    /// True when reopened from "Re-run setup wizard": finishing must only mark
    /// onboarding complete, never overwrite the user's custom tuning with the
    /// built-in default feel.
    pub replay: bool,
}

impl OnboardingState {
    /// First-run wizard (auto-opened on a fresh install).
    pub fn new() -> Self {
        Self {
            step: 0,
            scroll_px: 0.0,
            replay: false,
        }
    }

    /// Replayed wizard from About/Behavior settings.
    pub fn replay() -> Self {
        Self {
            step: 0,
            scroll_px: 0.0,
            replay: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Profile editor
// ---------------------------------------------------------------------------

pub struct ProfileEditorState {
    pub original_id: Option<String>,
    pub draft: ScrollProfile,
    pub is_new: bool,
    pub error: Option<String>,
    /// Requests keyboard focus + scroll back to the name field after a failed
    /// Save (e.g. empty name) so the validation error is immediately visible.
    pub focus_name: bool,
}

impl ProfileEditorState {
    pub fn new(settings: &AppSettings, id: String, existing: Option<&ScrollProfile>) -> Self {
        let draft = match existing {
            Some(p) => p.clone(),
            None => {
                let mut p = ScrollProfile {
                    id: id.clone(),
                    name: String::new(),
                    step_size_px: settings.step_size_px,
                    animation_time_ms: settings.animation_time_ms,
                    max_velocity: settings.max_velocity,
                    acceleration_max: settings.acceleration_max,
                    tail_to_head_ratio: settings.tail_to_head_ratio,
                    animation_easing: settings.animation_easing,
                    easing_mode: settings.easing_mode,
                    motion_options: settings.motion_options.clone(),
                    reverse_wheel_direction: settings.reverse_wheel_direction,
                    horizontal_smoothness: settings.horizontal_smoothness,
                    shift_wheel_behavior: settings.shift_wheel_behavior,
                    wheel_output_mode: settings.wheel_output_mode,
                    smooth_zoom: settings.smooth_zoom,
                    zoom_invert: settings.zoom_invert,
                    zoom_sensitivity: settings.zoom_sensitivity,
                    vertical_to_horizontal: false,
                    coast_brake_on_reversal: settings.coast_brake_on_reversal,
                    max_speed_px_s: settings.max_speed_px_s,
                    high_res_soft_knee_boost: settings.high_res_soft_knee_boost,
                    high_res_grab_grace_ms: settings.high_res_grab_grace_ms,
                    ..Default::default()
                };
                p.id = id;
                p
            }
        };
        Self {
            original_id: existing.map(|p| p.id.clone()),
            draft,
            is_new: existing.is_none(),
            error: None,
            focus_name: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Assign profile to app
// ---------------------------------------------------------------------------

/// Presentation decision for the running-apps picker shared by the Assign and
/// Excluded dialogs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningAppsPicker {
    /// A background worker is enumerating and no snapshot has been published
    /// yet: show the small loading hint instead of the empty/no-match hint.
    pub show_loading: bool,
    /// A worker is in flight: ask for a short repaint so the list appears
    /// promptly. Once a load completes (including an empty result or a failed
    /// worker spawn) this is false so the dialog cannot spin.
    pub request_repaint: bool,
}

/// Pure projection of the background running-apps cache state for one dialog
/// frame. `empty` is whether the current snapshot has no rows; `refreshing` is
/// the in-flight flag from [`super::logic::running_apps_frame`].
///
/// Loading is shown only while a worker is in flight and nothing has been
/// published yet. During a stale-while-refresh the existing list stays visible
/// (no loading hint) while the repaint flag keeps polling until the new
/// snapshot lands. After a completed attempt — even one that produced an empty
/// list or whose worker spawn failed — neither flag is set, so the dialog shows
/// its empty/no-match hint and stops repainting.
pub fn running_apps_picker(empty: bool, refreshing: bool) -> RunningAppsPicker {
    RunningAppsPicker {
        show_loading: empty && refreshing,
        request_repaint: refreshing,
    }
}

pub struct AssignState {
    pub process_name: String,
    pub monitor: String,
    pub profile_id: String,
    /// Original `(process, monitor)` when editing an existing binding; `None`
    /// when creating a new one. Used to remove the old binding if the apply
    /// moves it to another app/monitor scope.
    pub original: Option<(String, String)>,
    pub query: String,
    pub manual: String,
    pub running: Arc<Vec<RunningApp>>,
    pub error: Option<String>,
}

impl AssignState {
    pub fn new(
        settings: &AppSettings,
        current_app: Option<&str>,
        editing: Option<(String, String)>,
    ) -> Self {
        let original = editing.as_ref().map(|(process, monitor)| {
            (
                display_process_name(process),
                if monitor == ALL_MONITORS {
                    String::new()
                } else {
                    monitor.clone()
                },
            )
        });
        let first_profile = settings
            .profiles
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| PROFILE_DISABLED.to_owned());
        let (process_name, monitor, profile_id) = match &editing {
            Some((process, monitor)) => {
                let key = canonical_process_key(process);
                let pid = settings
                    .app_monitor_profiles
                    .iter()
                    .find(|b| {
                        canonical_process_key(&b.process_name) == key
                            && b.device_name.eq_ignore_ascii_case(monitor)
                    })
                    .map(|b| b.profile_id.clone())
                    .or_else(|| {
                        if monitor.is_empty() || monitor == ALL_MONITORS {
                            settings
                                .app_profiles
                                .iter()
                                .find(|(k, _)| canonical_process_key(k) == key)
                                .map(|(_, v)| v.clone())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| PROFILE_DISABLED.to_owned());
                (
                    display_process_name(process),
                    if monitor == ALL_MONITORS {
                        String::new()
                    } else {
                        monitor.clone()
                    },
                    pid,
                )
            }
            None => (
                current_app.map(display_process_name).unwrap_or_default(),
                String::new(),
                first_profile,
            ),
        };
        Self {
            process_name,
            monitor,
            profile_id,
            original,
            query: String::new(),
            manual: String::new(),
            // Seed from the background cache: an `Arc` clone when a snapshot is
            // already published (possibly stale), otherwise an empty list while
            // the worker enumerates off the frame thread.
            running: cached_running_apps(Instant::now()),
            error: None,
        }
    }
}

pub struct ExcludedState {
    pub query: String,
    pub manual: String,
    pub running: Arc<Vec<RunningApp>>,
}

impl ExcludedState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            manual: String::new(),
            // Same background-cache seed as `AssignState`: never blocks on
            // process/window enumeration.
            running: cached_running_apps(Instant::now()),
        }
    }
}

// ---------------------------------------------------------------------------
// Confirmation / backup
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "the parsed backup snapshot is carried by value so confirmation never re-reads or re-parses from disk on the UI thread"
)]
pub enum ConfirmAction {
    DeleteProfile(String),
    ResetAllSettings,
    UnlockReset,
    /// Import a backup whose file was already parsed off the frame thread
    /// (P2-5). Carries the parsed snapshot so confirmation never re-reads or
    /// re-parses the file on the UI thread.
    ImportBackup {
        path: PathBuf,
        settings: AppSettings,
    },
}

pub struct ConfirmState {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub danger: bool,
    pub action: ConfirmAction,
}

pub struct BackupState {
    pub path_input: String,
    pub status: Option<(bool, String)>,
    pub import_path: String,
    /// Last-seen `(path_input, import_path)` so a stale export/import status is
    /// cleared as soon as the user edits either path.
    pub(crate) seen_paths: (String, String),
}

impl BackupState {
    pub fn new(config_dir: &std::path::Path) -> Self {
        let ts = SmoothApp::now_unix_ms();
        let export = config_dir
            .join("backups")
            .join(format!("smoothscroll-settings-{ts}.json"));
        let path_input = export.to_string_lossy().into_owned();
        Self {
            path_input: path_input.clone(),
            status: None,
            import_path: String::new(),
            seen_paths: (path_input, String::new()),
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

impl SmoothApp {
    pub fn open_backup(&mut self) {
        let dir = self.shared.lock().config_dir.clone();
        self.backup = Some(BackupState::new(&dir));
    }

    pub fn unlock_keep_current(&mut self) {
        if self.unlock_in_flight {
            return;
        }
        let (settings, config_dir, dirty) = {
            let inner = self.shared.lock();
            (
                inner.settings.clone(),
                inner.config_dir.clone(),
                self.client_dirty,
            )
        };
        let paths = crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));

        // `--ui-only` preview: strictly read-only. A clean disk file may be
        // adopted in memory (read-only classify, no settings lock, no write);
        // a missing/still-locked file keeps the current in-memory settings. The
        // in-memory write lock is cleared and "unlocked" is confirmed, but
        // settings.json is never touched from a preview.
        if crate::ui::logic::unlock_storage_plan(self.direct_save)
            == crate::ui::logic::UnlockStoragePlan::InMemoryOnly
        {
            let next = match classify_settings_for_unlock(&paths.settings) {
                UnlockDiskState::Clean(disk) => disk,
                UnlockDiskState::Missing | UnlockDiskState::StillLocked => settings,
            };
            self.apply_adopted_settings(next, None, false);
            self.shared
                .log("ui-only preview: unlock applied in memory (no disk write)");
            return;
        }

        // UI child: the lock acquisition, disk re-classification, optional
        // merge+save (or save of the in-memory settings for missing/still-locked
        // files) and fsync all run on the persistence worker (P2-5). The worker
        // re-reads the disk under the settings lock; nothing is decided on the
        // frame thread beyond snapshotting the in-memory settings.
        let base = self.client_base.clone().unwrap_or_else(|| settings.clone());
        self.unlock_in_flight = true;
        if !self.jobs.send(PersistJob::UnlockKeep {
            paths,
            base,
            edited: settings,
            pending_dirty: dirty,
        }) {
            self.unlock_in_flight = false;
            let msg = self.tf(
                "native.unlock_fail",
                &[("error", "background worker unavailable")],
            );
            self.set_backup_status(false, &msg);
            self.push_toast(msg, ToastKind::Error);
        }
    }

    /// Reset to the built-in defaults and unlock saving: used by both the
    /// write-lock dialog's "Reset and unlock" and the regular "Reset to
    /// default" action (the shared confirmation text promises both). Keeps the
    /// user's language and marks onboarding as completed so the wizard does not
    /// pop up again. In the UI child the locked write runs on the persistence
    /// worker (P2-5); in a `--ui-only` preview the defaults are applied in
    /// memory only and settings.json is never written.
    pub fn reset_to_defaults(&mut self, toast_key: &'static str) {
        if self.unlock_in_flight {
            return;
        }
        let now = SmoothApp::now_unix_ms();
        let fresh = crate::ui::logic::reset_defaults_snapshot(&self.language, now);
        if crate::ui::logic::unlock_storage_plan(self.direct_save)
            == crate::ui::logic::UnlockStoragePlan::InMemoryOnly
        {
            self.commit_reset_settings(fresh, None, toast_key, false);
            self.shared
                .log("ui-only preview: reset applied in memory (no disk write)");
            return;
        }
        let config_dir = self.shared.lock().config_dir.clone();
        let paths = crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
        self.reset_toast_key = toast_key;
        self.unlock_in_flight = true;
        if !self.jobs.send(PersistJob::Reset { paths, fresh }) {
            self.unlock_in_flight = false;
            self.reset_toast_key = "native.saved";
            let msg = self.tf(
                "native.unlock_fail",
                &[("error", "background worker unavailable")],
            );
            self.set_backup_status(false, &msg);
            self.push_toast(msg, ToastKind::Error);
        }
    }

    /// Apply an adopted clean disk state (or a preview in-memory unlock) without
    /// writing: clear the write lock, replace shared/cached settings, sync
    /// locale/theme, update the signature when the state came from disk, reset
    /// save bookkeeping and confirm "unlocked".
    fn apply_adopted_settings(
        &mut self,
        settings: AppSettings,
        signature: Option<u64>,
        from_disk: bool,
    ) {
        let language = settings.language.clone();
        let theme = settings.theme;
        {
            let mut inner = self.shared.lock();
            inner.write_lock = None;
            inner.settings = settings.clone();
        }
        self.refresh_settings_cache();
        self.sync_locale(&language);
        self.theme_pref = theme;
        self.client_base = Some(settings);
        if from_disk {
            self.last_settings_sig = signature;
        }
        self.reset_client_save_state();
        self.push_toast(self.t("native.unlocked"), ToastKind::Ok);
        self.backup = None;
        if self.direct_save {
            // Let the tray runtime reload the fixed file / clear its lock state
            // immediately instead of waiting for its poll.
            platform::signal_main_wake();
        }
    }

    /// Apply a committed reset snapshot (background job success or the
    /// read-only preview path): defaults replace shared/cached settings, the
    /// write lock is cleared in memory, queued success toasts for discarded
    /// edits are dropped, and the reset confirmation toast is shown.
    fn commit_reset_settings(
        &mut self,
        settings: AppSettings,
        signature: Option<u64>,
        toast_key: &str,
        wake: bool,
    ) {
        let language = settings.language.clone();
        let theme = settings.theme;
        {
            let mut inner = self.shared.lock();
            inner.settings = settings.clone();
            inner.write_lock = None;
        }
        self.refresh_settings_cache();
        self.sync_locale(&language);
        self.theme_pref = theme;
        self.client_base = Some(settings);
        if signature.is_some() {
            self.last_settings_sig = signature;
        }
        // Reset discards edits held behind the lock: drop queued success toasts
        // too, so nothing claims "saved" for discarded edits.
        self.reset_client_save_state();
        self.push_toast(self.t(toast_key), ToastKind::Ok);
        if wake {
            platform::signal_main_wake();
        }
    }

    /// Apply a completed "Keep current & unlock" background outcome.
    pub(crate) fn finish_unlock_keep(&mut self, outcome: UnlockKeepOutcome) {
        match outcome {
            UnlockKeepOutcome::Adopted {
                settings,
                signature,
            } => self.apply_adopted_settings(settings, signature, true),
            UnlockKeepOutcome::Saved {
                settings,
                signature,
            } => {
                let language = settings.language.clone();
                let theme = settings.theme;
                {
                    let mut inner = self.shared.lock();
                    inner.write_lock = None;
                    inner.settings = settings.clone();
                }
                self.refresh_settings_cache();
                self.sync_locale(&language);
                self.theme_pref = theme;
                self.client_base = Some(settings);
                self.last_settings_sig = signature;
                // Persisting the pending edits commits their queued success
                // toasts; release them before "unlocked".
                let pending = self.pending_success_toasts.settle(true, &self.i18n);
                self.reset_client_save_state();
                for toast in pending {
                    self.push_toast(toast, ToastKind::Ok);
                }
                self.push_toast(self.t("native.unlocked"), ToastKind::Ok);
                self.backup = None;
                platform::signal_main_wake();
            }
            UnlockKeepOutcome::Busy => {
                let busy = self.t("native.settings_lock_busy");
                let msg = self.tf("native.unlock_fail", &[("error", busy.as_str())]);
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
            UnlockKeepOutcome::Failed(err) => {
                let msg = self.tf("native.unlock_fail", &[("error", err.as_str())]);
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    /// Apply a completed reset background outcome.
    pub(crate) fn finish_reset(&mut self, outcome: ResetOutcome) {
        let toast_key = self.reset_toast_key;
        self.reset_toast_key = "native.saved";
        match outcome {
            ResetOutcome::Saved {
                settings,
                signature,
            } => self.commit_reset_settings(settings, signature, toast_key, true),
            ResetOutcome::Busy => {
                let busy = self.t("native.settings_lock_busy");
                let msg = self.tf("native.unlock_fail", &[("error", busy.as_str())]);
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
            ResetOutcome::Failed(err) => {
                let msg = self.tf("native.unlock_fail", &[("error", err.as_str())]);
                self.set_backup_status(false, &msg);
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    pub fn unlock_reset(&mut self) {
        self.reset_to_defaults("native.unlocked");
    }

    pub fn dismiss_onboarding(&mut self) {
        self.onboarding = None;
        self.onboarding_dismissed = true;
        if self.settings().onboarding_completed_at.is_none() {
            self.patch(|s| s.onboarding_completed_at = Some(SmoothApp::now_unix_ms()));
        }
    }

    pub fn render_dialogs(&mut self, ctx: &egui::Context) {
        self.dialog_onboarding(ctx);
        // Assign/Excluded below profile editor so "Create profile" opened from
        // Assign shows the profile editor on top while keeping Assign's state
        // underneath for when the editor closes.
        self.dialog_assign(ctx);
        self.dialog_excluded(ctx);
        self.dialog_backup(ctx);
        self.dialog_profile_editor(ctx);
        self.dialog_confirm(ctx);
    }
}

/// What [`SmoothApp::unlock_keep_current`] should do after re-reading
/// `settings.json` under the cross-process settings lock.
#[derive(Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "the adopted settings snapshot is returned by value so callers can apply it without another parse"
)]
pub(crate) enum UnlockDiskState {
    /// The file no longer exists (the user deleted the locked file): the lock
    /// is cleared and the in-memory settings are written to recreate it.
    Missing,
    /// The file parses as a supported-schema settings file with no write lock:
    /// adopt the on-disk state instead of overwriting it.
    Clean(AppSettings),
    /// The file still yields a write lock (corrupt, unreadable, or written by a
    /// newer schema): keep the existing "keep current & unlock" overwrite.
    StillLocked,
}

/// Classify the on-disk settings file for `unlock_keep_current` without any
/// side effects (no backup write, no migration save, no lock re-entry).
pub(crate) fn classify_settings_for_unlock(path: &std::path::Path) -> UnlockDiskState {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<AppSettings>(&text) {
            Ok(mut settings) => {
                if settings.settings_schema_version
                    > smoothscroll_core::settings::CURRENT_SCHEMA_VERSION
                {
                    // A newer-schema file is still write-locked: do not adopt
                    // it here; the user asked to keep the current settings.
                    UnlockDiskState::StillLocked
                } else {
                    // Mirror the normal load path (clamp + one-time default
                    // style migration). Persisting the migration is left to the
                    // next load/save so "adopt" never rewrites the file.
                    settings.sanitize();
                    let _ = settings.migrate_default_style();
                    UnlockDiskState::Clean(settings)
                }
            }
            // Corrupt/unparsable file: still write-locked; keep current behavior.
            Err(_) => UnlockDiskState::StillLocked,
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => UnlockDiskState::Missing,
        // Unreadable (sharing/antivirus race): cannot verify it is clean; keep
        // the current overwrite behavior and report a save error if it fails.
        Err(_) => UnlockDiskState::StillLocked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-ui-unlock-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join("settings.json")
    }

    fn cleanup(path: &std::path::Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn unlock_classifier_reports_missing_file_as_missing() {
        let path = temp_settings_path("missing");
        assert_eq!(
            classify_settings_for_unlock(&path),
            UnlockDiskState::Missing
        );
        cleanup(&path);
    }

    #[test]
    fn unlock_classifier_adopts_valid_current_schema_file() {
        let path = temp_settings_path("clean");
        let disk = AppSettings {
            step_size_px: 111.0,
            language: "zh".to_owned(),
            ..AppSettings::default()
        };
        // Include an unknown top-level field (S-1 forward compatibility): the
        // adopted state must keep it in `AppSettings::extra`.
        let mut value = serde_json::to_value(&disk).expect("serialize settings");
        value["some_future_field"] = serde_json::json!({"nested": true});
        let raw = serde_json::to_string(&value).expect("serialize settings");
        std::fs::write(&path, &raw).expect("write settings");
        match classify_settings_for_unlock(&path) {
            UnlockDiskState::Clean(parsed) => {
                assert_eq!(parsed.step_size_px, 111.0);
                assert_eq!(parsed.language, "zh");
                assert_eq!(
                    parsed.extra.get("some_future_field"),
                    Some(&serde_json::json!({"nested": true})),
                    "unknown settings field must survive adopt + sanitize/migrate"
                );
            }
            other => panic!("expected Clean, got {other:?}"),
        }
        // Classifying must not rewrite the file (adopt, don't overwrite).
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        cleanup(&path);
    }

    #[test]
    fn unlock_classifier_keeps_still_locked_corrupt_file() {
        let path = temp_settings_path("corrupt");
        std::fs::write(&path, "{ this is not json").expect("write corrupt settings");
        assert_eq!(
            classify_settings_for_unlock(&path),
            UnlockDiskState::StillLocked
        );
        cleanup(&path);
    }

    #[test]
    fn unlock_classifier_keeps_still_locked_newer_schema_file() {
        let path = temp_settings_path("newer");
        let mut value =
            serde_json::to_value(AppSettings::default()).expect("serialize default settings");
        value["settings_schema_version"] =
            serde_json::json!(smoothscroll_core::settings::CURRENT_SCHEMA_VERSION + 1);
        std::fs::write(&path, serde_json::to_string(&value).unwrap()).expect("write newer");
        assert_eq!(
            classify_settings_for_unlock(&path),
            UnlockDiskState::StillLocked
        );
        cleanup(&path);
    }

    #[test]
    fn running_apps_picker_shows_loading_only_while_first_load_is_in_flight() {
        // First open: worker in flight with nothing published yet -> loading hint
        // and a 180 ms repaint loop.
        let first = running_apps_picker(true, true);
        assert!(first.show_loading);
        assert!(first.request_repaint);

        // Stale-while-refresh: the existing list stays visible without a loading
        // hint, but the dialog keeps repainting until the new snapshot lands.
        let stale = running_apps_picker(false, true);
        assert!(!stale.show_loading);
        assert!(stale.request_repaint);

        // Loaded (non-empty or legitimately empty) or a failed worker spawn (not
        // refreshing, empty snapshot): show the list / empty hint, never spin.
        for empty in [false, true] {
            let loaded = running_apps_picker(empty, false);
            assert!(!loaded.show_loading, "empty={empty}");
            assert!(
                !loaded.request_repaint,
                "no repaint loop after load completed (empty={empty})"
            );
        }
    }
}
