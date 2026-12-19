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
use super::{file_mtime, SmoothApp, ToastKind};
use crate::shared::Tab;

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
const DIALOG_LOCK_TIMEOUT: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------------------
// Onboarding
// ---------------------------------------------------------------------------

pub struct OnboardingState {
    pub step: u8,
    /// The single built-in default feel has been applied for the try-it step.
    pub applied: bool,
    pub scroll_px: f32,
    pub scroll_anim: f32,
}

impl OnboardingState {
    pub fn new() -> Self {
        Self {
            step: 0,
            applied: false,
            scroll_px: 0.0,
            scroll_anim: 0.0,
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
pub enum ConfirmAction {
    DeleteProfile(String),
    ResetStats,
    ResetAllSettings,
    UnlockReset,
    ImportBackup(PathBuf),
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
}

impl BackupState {
    pub fn new(config_dir: &std::path::Path) -> Self {
        let ts = SmoothApp::now_unix_ms();
        let export = config_dir
            .join("backups")
            .join(format!("smoothscroll-settings-{ts}.json"));
        Self {
            path_input: export.to_string_lossy().into_owned(),
            status: None,
            import_path: String::new(),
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
        let (settings, config_dir) = {
            let inner = self.shared.lock();
            (inner.settings.clone(), inner.config_dir.clone())
        };
        let paths = crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
        let Some(_guard) =
            crate::config::SettingsLock::acquire_timeout(&paths.config_dir, DIALOG_LOCK_TIMEOUT)
        else {
            let msg = self.tf(
                "native.unlock_fail",
                &[("error", "settings lock is busy; try again")],
            );
            self.push_toast(msg, ToastKind::Error);
            return;
        };
        match crate::config::save_settings(&paths.settings, &settings) {
            Ok(()) => {
                {
                    let mut inner = self.shared.lock();
                    inner.write_lock = None;
                    inner.settings = settings.clone();
                }
                self.refresh_settings_cache();
                self.client_base = Some(settings);
                self.last_settings_mtime = file_mtime(&paths.settings);
                self.client_dirty = false;
                self.client_save_failures = 0;
                self.client_dirty_since = None;
                self.client_retry_at = None;
                self.push_toast(self.t("native.unlocked"), ToastKind::Ok);
            }
            Err(err) => {
                let msg = self.tf("native.unlock_fail", &[("error", &err.to_string())]);
                self.push_toast(msg, ToastKind::Error);
            }
        }
    }

    pub fn unlock_reset(&mut self) {
        let config_dir = self.shared.lock().config_dir.clone();
        let paths = crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
        let mut fresh = AppSettings::default();
        // Keep the user's language where possible.
        fresh.language = self.language.clone();
        fresh.onboarding_completed_at = Some(SmoothApp::now_unix_ms());
        let Some(_guard) =
            crate::config::SettingsLock::acquire_timeout(&paths.config_dir, DIALOG_LOCK_TIMEOUT)
        else {
            let msg = self.tf(
                "native.unlock_fail",
                &[("error", "settings lock is busy; try again")],
            );
            self.push_toast(msg, ToastKind::Error);
            return;
        };
        match crate::config::save_settings(&paths.settings, &fresh) {
            Ok(()) => {
                {
                    let mut inner = self.shared.lock();
                    inner.settings = fresh.clone();
                    inner.write_lock = None;
                }
                self.refresh_settings_cache();
                self.client_base = Some(fresh);
                self.last_settings_mtime = file_mtime(&paths.settings);
                self.client_dirty = false;
                self.client_save_failures = 0;
                self.client_dirty_since = None;
                self.client_retry_at = None;
                self.push_toast(self.t("native.unlocked"), ToastKind::Ok);
            }
            Err(err) => {
                let msg = self.tf("native.unlock_fail", &[("error", &err.to_string())]);
                self.push_toast(msg, ToastKind::Error);
            }
        }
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
        self.dialog_profile_editor(ctx);
        self.dialog_assign(ctx);
        self.dialog_excluded(ctx);
        self.dialog_backup(ctx);
        self.dialog_confirm(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
