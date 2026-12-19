//! Modal dialogs, onboarding wizard, profile editor/assignment and the pure
//! in-UI A/B motion simulation.

use eframe::egui::{
    self, Align, Align2, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    Ui, Vec2,
};
use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{
    resolve_route, Axis, EffectiveConfig, InputSource, RouteFlags, RouteInput,
};
use smoothscroll_core::settings::{
    canonical_process_key, display_process_name, AppSettings, EasingMode, MotionOptions, Precision,
    ScrollProfile, ShiftWheelBehavior, WheelOutputMode, ALL_MONITORS,
    DEFAULT_STYLE_ACCELERATION_MAX, DEFAULT_STYLE_ANIMATION_MS, DEFAULT_STYLE_MAX_VELOCITY,
    DEFAULT_STYLE_STEP_PX, DEFAULT_STYLE_TAIL_RATIO, PROFILE_DISABLED,
};
use smoothscroll_platform as platform;
use smoothscroll_platform::RunningApp;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::theme::{bold_font, regular_font};
use super::widgets as w;
use super::{file_mtime, SmoothApp, ToastKind};
use crate::shared::Tab;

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

pub struct AssignState {
    pub process_name: String,
    pub monitor: String,
    pub profile_id: String,
    pub query: String,
    pub manual: String,
    pub running: Vec<RunningApp>,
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
            running: platform::list_running_apps(),
            error: None,
        }
    }
}

pub struct ExcludedState {
    pub query: String,
    pub manual: String,
    pub running: Vec<RunningApp>,
}

impl ExcludedState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            manual: String::new(),
            running: platform::list_running_apps(),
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
// A/B comparison state and pure simulation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoScenario {
    Single,
    Rolling,
    Reversal,
    Flick,
}

impl DemoScenario {
    pub const ALL: [DemoScenario; 4] = [
        DemoScenario::Single,
        DemoScenario::Rolling,
        DemoScenario::Reversal,
        DemoScenario::Flick,
    ];

    pub fn key(self) -> &'static str {
        match self {
            DemoScenario::Single => "demo_single",
            DemoScenario::Rolling => "demo_rolling",
            DemoScenario::Reversal => "demo_reversal",
            DemoScenario::Flick => "demo_flick",
        }
    }

    fn events(self) -> Vec<(f64, f64)> {
        match self {
            DemoScenario::Single => vec![(0.0, -120.0)],
            DemoScenario::Rolling => (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect(),
            DemoScenario::Reversal => {
                let mut v: Vec<(f64, f64)> = (0..5).map(|i| (i as f64 * 50.0, -120.0)).collect();
                v.extend((0..5).map(|i| (250.0 + i as f64 * 50.0, 120.0)));
                v
            }
            DemoScenario::Flick => vec![
                (0.0, -120.0),
                (60.0, -120.0),
                (100.0, -120.0),
                (120.0, -120.0),
            ],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SimResult {
    /// Cumulative emitted output at each simulation tick (time ms, cumulative units).
    pub series: Vec<(f64, f64)>,
    pub total: f64,
    pub first_output: Option<i32>,
    pub settle_ms: f64,
    pub n_rows: usize,
}

fn event_times(events: &[(f64, f64)]) -> Vec<f64> {
    events.iter().map(|(t, _)| *t).collect()
}

/// Run the same engine used for real input at a logical 120 Hz.
fn simulate(
    settings: &AppSettings,
    scenario: DemoScenario,
    reference: bool,
    include_advanced: bool,
) -> SimResult {
    let mut s = settings.clone();
    if reference {
        s.motion_options = MotionOptions::default();
        // Reference is the old engine path: legacy ease/precision, no V3.
    } else if !include_advanced {
        s.motion_options.precision = Precision::Legacy;
        s.motion_options.detent_cadence = false;
        s.motion_options.flick_momentum = false;
        s.motion_options.cancel_on_reversal = true;
    }
    s.enabled = true;
    let input = RouteInput {
        process_name: "abi-demo.exe",
        monitor_device_name: "",
        monitor_height_px: 1080.0,
        device_key: None,
        modifiers: smoothscroll_core::routing::Modifiers::default(),
        axis: Axis::Vertical,
        source: InputSource::Wheel,
        delta: -120,
        target_elevated: false,
        target_windows_app: false,
        os_reduce_motion: false,
        own_window: false,
    };
    let decision = resolve_route(&s, &input);
    let eff: EffectiveConfig = decision.effective;
    let events = scenario.events();
    let times = event_times(&events);
    let mut engine = ScrollEngine::new();
    let dt = 1000.0 / 120.0;
    let mut now = 0.0f64;
    let mut ei = 0usize;
    let mut emitted = 0.0f64;
    let mut series = Vec::new();
    let mut first_output = None;
    let mut last_output_ms = 0.0f64;
    let mut rows = 0usize;
    let flags = RouteFlags::default();
    for _ in 0..2400 {
        now += dt;
        while ei < events.len() && times[ei] <= now + 1e-9 {
            engine.on_wheel(
                Axis::Vertical,
                events[ei].1,
                events[ei].0,
                &eff,
                &flags,
                InputSource::Wheel,
            );
            ei += 1;
        }
        let outs = engine.step(dt, now);
        for o in &outs {
            if first_output.is_none() && o.delta != 0 {
                first_output = Some(o.delta);
            }
            emitted += o.delta as f64;
            rows += 1;
            last_output_ms = now;
        }
        series.push((now, emitted));
        if ei == events.len() && !engine.has_pending() {
            break;
        }
    }
    SimResult {
        series,
        total: emitted,
        first_output,
        settle_ms: last_output_ms,
        n_rows: rows,
    }
}

pub struct AbState {
    pub scenario: DemoScenario,
    pub include_advanced: bool,
    pub playing: bool,
    pub started: Option<Instant>,
    key: String,
    pub a: Option<SimResult>,
    pub b: Option<SimResult>,
    pub duration_ms: f64,
}

impl AbState {
    pub fn new() -> Self {
        Self {
            scenario: DemoScenario::Rolling,
            include_advanced: true,
            playing: false,
            started: None,
            key: String::new(),
            a: None,
            b: None,
            duration_ms: 1000.0,
        }
    }

    pub fn sync(&mut self, settings: &AppSettings) {
        let key = format!(
            "{}|{}|{}",
            self.scenario.key(),
            self.include_advanced,
            serde_json::to_string(settings).unwrap_or_default()
        );
        if key == self.key && self.a.is_some() && self.b.is_some() {
            return;
        }
        self.key = key;
        let a = simulate(settings, self.scenario, true, self.include_advanced);
        let b = simulate(settings, self.scenario, false, self.include_advanced);
        self.duration_ms = a.settle_ms.max(b.settle_ms).max(300.0) + 120.0;
        self.a = Some(a);
        self.b = Some(b);
        self.playing = false;
        self.started = None;
    }

    pub fn play(&mut self) {
        self.playing = true;
        self.started = Some(Instant::now());
    }

    pub fn reset(&mut self) {
        self.playing = false;
        self.started = None;
    }

    /// Playback position (ms) and whether still playing.
    pub fn playhead(&mut self) -> (f64, bool) {
        if !self.playing {
            return (0.0, false);
        }
        let elapsed = self
            .started
            .map(|s| s.elapsed().as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        if elapsed >= self.duration_ms {
            self.playing = false;
            (self.duration_ms, false)
        } else {
            (elapsed, true)
        }
    }

    pub fn value_at(sim: &SimResult, t_ms: f64) -> f64 {
        if sim.series.is_empty() {
            return 0.0;
        }
        if t_ms <= sim.series[0].0 {
            return sim.series[0].1;
        }
        let last = sim.series[sim.series.len() - 1];
        if t_ms >= last.0 {
            return last.1;
        }
        let idx = sim.series.partition_point(|(t, _)| *t <= t_ms);
        if idx == 0 {
            return sim.series[0].1;
        }
        let (t0, v0) = sim.series[idx - 1];
        let (t1, v1) = sim.series[idx];
        if (t1 - t0).abs() < 1e-9 {
            v1
        } else {
            v0 + (v1 - v0) * ((t_ms - t0) / (t1 - t0))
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

    fn dialog_onboarding(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.onboarding.take() else {
            return;
        };
        let p = self.p;
        let step = state.step;
        let mut back = false;
        let mut skip = false;
        let mut start = false;
        let mut finish = false;

        egui::Window::new("SmoothScroll")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.set_width(600.0);
                ui.add_space(4.0);
                match step {
                    0 => {
                        ui.label(
                            RichText::new(self.t("onboarding_intro.title"))
                                .font(bold_font(20.0))
                                .color(p.text),
                        );
                        ui.add_space(2.0);
                        w::muted(ui, &p, &self.t("onboarding_intro.body"));
                        ui.add_space(12.0);
                        if w::primary_button(ui, &p, &self.t("onboarding_intro.start"), true) {
                            start = true;
                        }
                    }
                    _ => {
                        w::subheading(ui, &p, &self.t("onboarding.step3.title"));
                        w::muted(ui, &p, &self.t("onboarding.step3.subtitle"));
                        ui.add_space(8.0);
                        self.onboarding_try_card(ui);
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if w::secondary_button(ui, &p, &self.t("onboarding.back"), true) {
                                back = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if w::primary_button(ui, &p, &self.t("onboarding.finish"), true) {
                                    finish = true;
                                }
                            });
                        });
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let step_num = if step == 0 { 1 } else { 2 };
                    w::tiny(ui, &p, &format!("{step_num} / 2"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::link_button(ui, &p, &self.t("onboarding_intro.skip")) {
                            skip = true;
                        }
                    });
                });
            });

        if start {
            // Apply the single built-in feel before showing the try-it card so
            // the preview is truthful even when re-running the wizard from
            // custom settings. Finishing keeps it; skipping keeps it too.
            self.patch(|s| s.apply_default_style());
            state.applied = true;
            state.step = 1;
        }
        let mut restore = true;
        if back {
            state.step = 0;
        }
        if finish {
            let applied = state.applied;
            restore = false;
            self.onboarding = None;
            let ts = SmoothApp::now_unix_ms();
            self.patch(|s| {
                if !applied {
                    s.apply_default_style();
                }
                s.onboarding_completed_at = Some(ts);
            });
            self.push_toast(self.t("native.saved"), ToastKind::Ok);
        }
        if skip {
            restore = false;
            self.dismiss_onboarding();
        }
        if restore && self.onboarding.is_none() {
            self.onboarding = Some(state);
        }
    }

    fn onboarding_try_card(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let id = egui::Id::unique("onboarding_scroll_card");
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover());
        let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        let _ = ui.interact(rect, id, Sense::hover());
        let mut scroll_px = scroll;
        if let Some(state) = self.onboarding.as_mut() {
            if scroll_px.abs() > 0.01 {
                state.scroll_px = (state.scroll_px + scroll_px * 0.6).clamp(0.0, 140.0);
                state.scroll_anim = 1.0;
            }
            state.scroll_anim *= 0.94;
            scroll_px = state.scroll_px;
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(14), p.card);
        painter.rect_stroke(
            rect,
            CornerRadius::same(14),
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
        let mut y = rect.top() + 20.0 - scroll_px * 0.35;
        for i in 0..7 {
            let line_w = rect.width() * (0.45 + 0.35 * ((i * 37 % 10) as f32 / 10.0));
            let line = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 22.0, y),
                Vec2::new(line_w, 9.0),
            );
            let visible = line.min.y > rect.top() + 8.0 && line.max.y < rect.bottom() - 8.0;
            if visible {
                painter.rect_filled(
                    line,
                    CornerRadius::same(5),
                    if i % 3 == 0 {
                        p.accent_soft
                    } else {
                        p.card_soft
                    },
                );
            }
            y += 22.0;
        }
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            self.t("native.welcome_try_hint"),
            regular_font(12.5),
            p.muted,
        );
        let _ = settings;
    }

    fn dialog_profile_editor(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.profile_editor.take() else {
            return;
        };
        let p = self.p;
        let mut save = false;
        let mut cancel = false;
        let title = if st.is_new {
            self.t("native.profile_new")
        } else {
            self.tf("native.profile_edit", &[("name", st.draft.name.as_str())])
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(true)
            .default_width(640.0)
            .min_width(600.0)
            .max_width(720.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(600.0);
                ScrollArea::vertical()
                    .max_height(540.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        w::section_label(ui, &p, &self.t("profiles.field.name"));
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut st.draft.name)
                                .hint_text(self.t("native.profile_name_placeholder"))
                                .desired_width(ui.available_width())
                                .font(regular_font(13.5)),
                        );
                        let _ = resp;
                        ui.add_space(6.0);
                        w::hsep(ui, &p);
                        w::section_label(ui, &p, &self.t("tabs.advanced.title"));
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.step_size.title"),
                            &self.t("settings.step_size.desc"),
                            &mut st.draft.step_size_px,
                            10.0..=500.0,
                            1.0,
                            " px",
                            0,
                            DEFAULT_STYLE_STEP_PX,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.anim_time.title"),
                            &self.t("settings.anim_time.desc"),
                            &mut st.draft.animation_time_ms,
                            10.0..=2000.0,
                            10.0,
                            " ms",
                            0,
                            DEFAULT_STYLE_ANIMATION_MS,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.max_velocity.title"),
                            &self.t("settings.max_velocity.desc"),
                            &mut st.draft.max_velocity,
                            5.0..=50.0,
                            1.0,
                            "",
                            0,
                            DEFAULT_STYLE_MAX_VELOCITY,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.accel_max.title"),
                            &self.t("settings.accel_max.desc"),
                            &mut st.draft.acceleration_max,
                            1.0..=20.0,
                            0.5,
                            "×",
                            1,
                            DEFAULT_STYLE_ACCELERATION_MAX,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.tail_ratio.title"),
                            &self.t("settings.tail_ratio.desc"),
                            &mut st.draft.tail_to_head_ratio,
                            1.0..=8.0,
                            0.1,
                            "",
                            1,
                            DEFAULT_STYLE_TAIL_RATIO,
                            true,
                        );
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.easing_toggle.title"),
                            Some(&self.t("settings.easing_toggle.desc")),
                            st.draft.animation_easing,
                            true,
                        ) {
                            st.draft.animation_easing = v;
                        }
                        let easing_opts = [
                            (EasingMode::Linear, self.t("settings.easing_curve.Linear")),
                            (
                                EasingMode::CubicOut,
                                self.t("settings.easing_curve.CubicOut"),
                            ),
                            (
                                EasingMode::QuinticOut,
                                self.t("settings.easing_curve.QuinticOut"),
                            ),
                            (
                                EasingMode::ExponentialOut,
                                self.t("settings.easing_curve.ExponentialOut"),
                            ),
                            (EasingMode::Pulse, self.t("settings.easing_curve.Pulse")),
                        ];
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(self.t("settings.easing_curve.title"))
                                    .font(regular_font(13.0))
                                    .color(p.text),
                            );
                            if let Some(v) = w::select(
                                ui,
                                &p,
                                "profile_easing",
                                &st.draft.easing_mode,
                                &easing_opts,
                                190.0,
                                true,
                            ) {
                                st.draft.easing_mode = v;
                            }
                        });
                        w::motion_options_ui(ui, &p, &self.i18n, &mut st.draft.motion_options);
                        ui.add_space(6.0);
                        w::hsep(ui, &p);
                        w::section_label(ui, &p, &self.t("section.direction"));
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.reverse_wheel.title"),
                            Some(&self.t("settings.reverse_wheel.desc")),
                            st.draft.reverse_wheel_direction,
                            true,
                        ) {
                            st.draft.reverse_wheel_direction = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.horizontal_smoothness.title"),
                            Some(&self.t("settings.horizontal_smoothness.desc")),
                            st.draft.horizontal_smoothness,
                            true,
                        ) {
                            st.draft.horizontal_smoothness = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("native.vertical_to_horizontal"),
                            Some(&self.t("native.vertical_to_horizontal_desc")),
                            st.draft.vertical_to_horizontal,
                            true,
                        ) {
                            st.draft.vertical_to_horizontal = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.smooth_zoom.title"),
                            Some(&self.t("settings.smooth_zoom.desc")),
                            st.draft.smooth_zoom,
                            true,
                        ) {
                            st.draft.smooth_zoom = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.zoom_invert.title"),
                            Some(&self.t("settings.zoom_invert.desc")),
                            st.draft.zoom_invert,
                            true,
                        ) {
                            st.draft.zoom_invert = v;
                        }
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.zoom_sensitivity.title"),
                            &self.t("settings.zoom_sensitivity.desc"),
                            &mut st.draft.zoom_sensitivity,
                            0.25..=3.0,
                            0.05,
                            "×",
                            2,
                            1.0,
                            true,
                        );
                        ui.add_space(4.0);
                        w::hsep(ui, &p);
                        w::section_label(ui, &p, &self.t("section.behavior"));
                        let shift_opts = [
                            (
                                ShiftWheelBehavior::Preserve,
                                self.t("settings.shift_wheel_conversion.title"),
                            ),
                            (
                                ShiftWheelBehavior::ConvertToHorizontal,
                                self.t("settings.shift_wheel_conversion.title"),
                            ),
                        ];
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(self.t("settings.shift_wheel_conversion.title"))
                                    .font(regular_font(13.0))
                                    .color(p.text),
                            );
                            if let Some(v) = w::select(
                                ui,
                                &p,
                                "profile_shift",
                                &st.draft.shift_wheel_behavior,
                                &shift_opts,
                                180.0,
                                true,
                            ) {
                                st.draft.shift_wheel_behavior = v;
                            }
                        });
                        let out_opts = [
                            (
                                WheelOutputMode::SmoothPulses,
                                self.t("settings.wheel_output_mode.smooth"),
                            ),
                            (
                                WheelOutputMode::PreserveWholeNotches,
                                self.t("settings.wheel_output_mode.notches"),
                            ),
                            (
                                WheelOutputMode::Raw,
                                self.t("settings.wheel_output_mode.raw"),
                            ),
                        ];
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(self.t("settings.wheel_output_mode.title"))
                                    .font(regular_font(13.0))
                                    .color(p.text),
                            );
                            if let Some(v) = w::select(
                                ui,
                                &p,
                                "profile_out",
                                &st.draft.wheel_output_mode,
                                &out_opts,
                                190.0,
                                true,
                            ) {
                                st.draft.wheel_output_mode = v;
                            }
                        });
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.coast_brake.title"),
                            Some(&self.t("settings.coast_brake.desc")),
                            st.draft.coast_brake_on_reversal,
                            true,
                        ) {
                            st.draft.coast_brake_on_reversal = v;
                        }
                        let cap_on = st.draft.max_speed_px_s.is_some();
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            &self.t("settings.max_speed_cap.title"),
                            Some(&self.t("settings.max_speed_cap.desc")),
                            cap_on,
                            true,
                        ) {
                            st.draft.max_speed_px_s = if v { Some(4000.0) } else { None };
                        }
                        if let Some(cap) = st.draft.max_speed_px_s.as_mut() {
                            w::slider_row(
                                ui,
                                &p,
                                &self.t("settings.max_speed_cap.title"),
                                "",
                                cap,
                                600.0..=20000.0,
                                100.0,
                                " px/s",
                                0,
                                4000.0,
                                true,
                            );
                        }
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.high_res_soft_knee.title"),
                            &self.t("settings.high_res_soft_knee.desc"),
                            &mut st.draft.high_res_soft_knee_boost,
                            0.0..=4.0,
                            0.1,
                            "",
                            2,
                            0.0,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.t("settings.high_res_grab_grace.title"),
                            &self.t("settings.high_res_grab_grace.desc"),
                            &mut st.draft.high_res_grab_grace_ms,
                            0.0..=1000.0,
                            25.0,
                            " ms",
                            0,
                            0.0,
                            true,
                        );
                        ui.add_space(6.0);
                        if let Some(err) = &st.error {
                            ui.label(RichText::new(err).font(regular_font(12.0)).color(p.red));
                        }
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, &self.t("common.cancel"), true) {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::primary_button(ui, &p, &self.t("common.save"), true) {
                            save = true;
                        }
                    });
                });
            });
        if cancel {
            return;
        }
        if save {
            let name = st.draft.name.trim().to_owned();
            if name.is_empty() {
                st.error = Some(self.t("profiles.name_required"));
                self.profile_editor = Some(st);
                return;
            }
            st.draft.name = name.clone();
            let is_new = st.is_new;
            let original_id = st.original_id.clone();
            let mut draft = st.draft.clone();
            let mut err: Option<String> = None;
            let ok = self.patch(|s| {
                if let Some(orig) = &original_id {
                    if let Some(existing) = s.profiles.iter_mut().find(|p| &p.id == orig) {
                        draft.id = existing.id.clone();
                        *existing = draft.clone();
                    } else {
                        draft.id = format!("profile-{}", SmoothApp::now_unix_ms());
                        s.profiles.push(draft.clone());
                    }
                } else {
                    if draft.id.trim().is_empty() || s.profiles.iter().any(|p| p.id == draft.id) {
                        draft.id = format!("profile-{}", SmoothApp::now_unix_ms());
                    }
                    s.profiles.push(draft.clone());
                }
            });
            if ok {
                let msg = self.tf("profiles.saved", &[("name", name.as_str())]);
                self.push_toast(msg, ToastKind::Ok);
                let _ = is_new;
            } else {
                err = Some(self.t("errors.profile_update_failed"));
            }
            if let Some(e) = err {
                st.error = Some(e);
                self.profile_editor = Some(st);
            }
        } else {
            self.profile_editor = Some(st);
        }
    }

    fn dialog_assign(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.assign.take() else {
            return;
        };
        let p = self.p;
        let settings = self.settings();
        let mut apply = false;
        let mut cancel = false;
        let mut refresh = false;
        let mut new_profile = false;
        egui::Window::new(self.t("native.assign_app"))
            .collapsible(false)
            .resizable(true)
            .default_width(560.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(520.0);
                w::muted(ui, &p, &self.t("native.assign_app_desc"));
                ui.add_space(8.0);

                w::section_label(ui, &p, &self.t("native.profile"));
                let mut opts: Vec<(String, String)> =
                    vec![(PROFILE_DISABLED.to_owned(), self.t("tray.profile_disabled"))];
                for profile in &settings.profiles {
                    opts.push((profile.id.clone(), profile.name.clone()));
                }
                if let Some(sel) =
                    w::select(ui, &p, "assign_profile", &st.profile_id, &opts, 260.0, true)
                {
                    st.profile_id = sel;
                }
                if settings.profiles.is_empty() {
                    ui.add_space(2.0);
                    if w::link_button(ui, &p, &format!("+ {}", self.t("profiles.create"))) {
                        new_profile = true;
                    }
                }
                ui.add_space(8.0);

                w::section_label(ui, &p, &self.t("native.monitor"));
                let mut mon_opts: Vec<(String, String)> =
                    vec![(String::new(), self.t("native.all_monitors"))];
                for m in &settings.monitor_profiles {
                    let label = if m.friendly_name.trim().is_empty() {
                        m.device_name.clone()
                    } else {
                        m.friendly_name.clone()
                    };
                    mon_opts.push((m.device_name.clone(), label));
                }
                for m in platform::list_monitors() {
                    if !mon_opts
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case(&m.device_name))
                    {
                        mon_opts.push((
                            m.device_name.clone(),
                            if m.friendly_name.trim().is_empty() {
                                m.device_name.clone()
                            } else {
                                m.friendly_name.clone()
                            },
                        ));
                    }
                }
                if let Some(sel) = w::select(
                    ui,
                    &p,
                    "assign_monitor",
                    &st.monitor,
                    &mon_opts,
                    300.0,
                    true,
                ) {
                    st.monitor = sel;
                }
                ui.add_space(8.0);

                w::section_label(ui, &p, &self.t("native.pick_running"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .hint_text(self.t("native.search"))
                            .desired_width(360.0),
                    );
                    if w::link_button(ui, &p, &self.t("apppicker.refresh")) {
                        refresh = true;
                    }
                });
                ui.add_space(4.0);
                let q = st.query.trim().to_ascii_lowercase();
                let mut picked: Option<String> = None;
                let mut shown = 0usize;
                ScrollArea::vertical()
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for app in st.running.iter() {
                            let hay = format!("{} {}", app.display_name, app.process_name)
                                .to_ascii_lowercase();
                            if !q.is_empty() && !hay.contains(&q) {
                                continue;
                            }
                            shown += 1;
                            let selected = canonical_process_key(&st.process_name)
                                == canonical_process_key(&app.process_name);
                            let label = if app.display_name.trim().is_empty()
                                || app.display_name.eq_ignore_ascii_case(&app.process_name)
                            {
                                app.process_name.clone()
                            } else {
                                format!("{}  ·  {}", app.display_name, app.process_name)
                            };
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .font(regular_font(12.5))
                                    .color(if selected { p.on_accent } else { p.text }),
                            )
                            .fill(if selected { p.accent } else { p.input })
                            .corner_radius(7)
                            .min_size(Vec2::new(ui.available_width(), 28.0));
                            if ui.add(btn).clicked() {
                                picked = Some(display_process_name(&app.process_name));
                            }
                        }
                        if st.running.is_empty() {
                            w::muted(ui, &p, &self.t("common.loading_settings"));
                        }
                    });
                let _ = shown;
                if let Some(app) = picked {
                    st.process_name = app;
                    st.manual.clear();
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.manual)
                            .hint_text(self.t("native.manual_name"))
                            .desired_width(260.0),
                    );
                    w::muted(ui, &p, &self.t("native.process_name"));
                });
                if !st.manual.trim().is_empty() {
                    st.process_name = display_process_name(&st.manual);
                } else if !st.process_name.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            self.t("native.process_name"),
                            display_process_name(&st.process_name)
                        ))
                        .font(bold_font(12.0))
                        .color(p.accent),
                    );
                }
                if let Some(err) = &st.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).font(regular_font(12.0)).color(p.red));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, &self.t("common.cancel"), true) {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = !st.process_name.trim().is_empty()
                            && (st.profile_id == PROFILE_DISABLED
                                || settings.profiles.iter().any(|p| p.id == st.profile_id));
                        if w::primary_button(ui, &p, &self.t("native.apply"), enabled) {
                            apply = true;
                        }
                    });
                });
            });
        if refresh {
            st.running = platform::list_running_apps();
        }
        if new_profile {
            self.tab = Tab::Apps;
            let id = format!("profile-{}", SmoothApp::now_unix_ms());
            self.profile_editor = Some(ProfileEditorState::new(&self.settings(), id, None));
            return;
        }
        if cancel {
            return;
        }
        if apply {
            let process = st.process_name.clone();
            let monitor = st.monitor.clone();
            let profile_id = st.profile_id.clone();
            let mut err: Option<String> = None;
            let invalid_msg = self.t("errors.app_profile_assign_failed");
            let changed = self.patch(|s| {
                if !monitor.is_empty() {
                    // Remove any existing monitor-specific binding for this app
                    // on the chosen monitor before setting/replacing it.
                    s.app_monitor_profiles.retain(|b| {
                        !(canonical_process_key(&b.process_name) == canonical_process_key(&process)
                            && b.device_name.eq_ignore_ascii_case(&monitor))
                    });
                    if profile_id != PROFILE_DISABLED
                        && !s.profiles.iter().any(|p| p.id == profile_id)
                    {
                        err = Some(invalid_msg.clone());
                        return;
                    }
                    let friendly = s
                        .monitor_profiles
                        .iter()
                        .find(|m| m.device_name.eq_ignore_ascii_case(&monitor))
                        .map(|m| m.friendly_name.clone())
                        .unwrap_or_default();
                    smoothscroll_core::routing::set_app_monitor_profile(
                        s,
                        &process,
                        &monitor,
                        &friendly,
                        &profile_id,
                    );
                } else {
                    s.set_app_profile(&process, &profile_id);
                }
            });
            if changed {
                let name = display_process_name(&process);
                let profile_name = if profile_id == PROFILE_DISABLED {
                    self.t("tray.profile_disabled")
                } else {
                    settings
                        .profiles
                        .iter()
                        .find(|p| p.id == profile_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| profile_id.clone())
                };
                let msg = self.tf(
                    "app_profiles.assigned",
                    &[("name", name.as_str()), ("profile", profile_name.as_str())],
                );
                self.push_toast(msg, ToastKind::Ok);
            } else if let Some(e) = err {
                st.error = Some(e);
                self.assign = Some(st);
            } else {
                let msg = self.t("profiles.name_required");
                st.error = Some(msg);
                self.assign = Some(st);
            }
        } else {
            self.assign = Some(st);
        }
    }

    fn dialog_excluded(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.excluded_add.take() else {
            return;
        };
        let p = self.p;
        let mut add: Option<String> = None;
        let mut cancel = false;
        let mut refresh = false;
        egui::Window::new(self.t("excluded.dialog.title"))
            .collapsible(false)
            .resizable(true)
            .default_width(500.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                w::muted(ui, &p, &self.t("excluded.dialog.desc"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .hint_text(self.t("excluded.dialog.filter"))
                            .desired_width(340.0),
                    );
                    if w::link_button(ui, &p, &self.t("apppicker.refresh")) {
                        refresh = true;
                    }
                });
                ui.add_space(4.0);
                let q = st.query.trim().to_ascii_lowercase();
                ScrollArea::vertical()
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for app in st.running.iter() {
                            let hay = format!("{} {}", app.display_name, app.process_name)
                                .to_ascii_lowercase();
                            if !q.is_empty() && !hay.contains(&q) {
                                continue;
                            }
                            let label = if app.display_name.trim().is_empty()
                                || app.display_name.eq_ignore_ascii_case(&app.process_name)
                            {
                                app.process_name.clone()
                            } else {
                                format!("{}  ·  {}", app.display_name, app.process_name)
                            };
                            let btn = egui::Button::new(
                                RichText::new(label).font(regular_font(12.5)).color(p.text),
                            )
                            .fill(p.input)
                            .corner_radius(7)
                            .min_size(Vec2::new(ui.available_width(), 28.0));
                            if ui.add(btn).clicked() {
                                add = Some(canonical_process_key(&app.process_name));
                            }
                        }
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.manual)
                            .hint_text(self.t("excluded.dialog.manual"))
                            .desired_width(280.0),
                    );
                    if w::primary_button(
                        ui,
                        &p,
                        &self.t("excluded.dialog.manual_button"),
                        !st.manual.trim().is_empty(),
                    ) {
                        add = Some(canonical_process_key(&st.manual));
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, &self.t("excluded.dialog.cancel"), true) {
                        cancel = true;
                    }
                });
            });
        if refresh {
            st.running = platform::list_running_apps();
        }
        if cancel {
            return;
        }
        if let Some(name) = add {
            let key = canonical_process_key(&name);
            if key.is_empty() {
                self.excluded_add = Some(st);
                return;
            }
            self.patch(|s| {
                if !s
                    .excluded_apps
                    .iter()
                    .any(|a| canonical_process_key(a) == key)
                {
                    s.excluded_apps.push(format!("{key}.exe"));
                }
            });
            let msg = self.tf("excluded.added", &[("name", &format!("{key}.exe"))]);
            self.push_toast(msg, ToastKind::Ok);
        } else {
            self.excluded_add = Some(st);
        }
    }

    fn dialog_backup(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.backup.take() else {
            return;
        };
        let p = self.p;
        let mut export = false;
        let mut import = false;
        let mut close = false;
        let mut unlock_keep = false;
        let mut unlock_reset = false;
        let write_lock = self.shared.lock().write_lock.clone();
        let mut open_folder = false;
        egui::Window::new(self.t("backup.title"))
            .collapsible(false)
            .resizable(true)
            .default_width(600.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(560.0);
                w::muted(ui, &p, &self.t("backup.description"));
                ui.add_space(8.0);
                if let Some(lock) = &write_lock {
                    Frame::new()
                        .fill(p.red_soft)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(self.t("backup.write_locked_title"))
                                    .font(bold_font(13.5))
                                    .color(p.red),
                            );
                            let body = match lock.kind {
                                crate::config::WriteLockKind::NewerSchema => {
                                    self.t("native.write_locked_newer")
                                }
                                crate::config::WriteLockKind::Corrupt => {
                                    self.t("native.write_locked_corrupt")
                                }
                            };
                            ui.label(RichText::new(body).font(regular_font(12.0)).color(p.text));
                            if let Some(backup) = &lock.backup {
                                ui.label(
                                    RichText::new(self.tf(
                                        "backup.write_locked_backup",
                                        &[("path", backup.to_string_lossy().as_ref())],
                                    ))
                                    .font(regular_font(11.5))
                                    .color(p.muted),
                                );
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if w::secondary_button(
                                    ui,
                                    &p,
                                    &self.t("backup.unlock_keep_current"),
                                    true,
                                ) {
                                    unlock_keep = true;
                                }
                                if w::danger_button(
                                    ui,
                                    &p,
                                    &self.t("backup.reset_and_unlock"),
                                    true,
                                ) {
                                    unlock_reset = true;
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
                w::section_label(ui, &p, &self.t("backup.export"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.path_input)
                            .desired_width(400.0)
                            .font(regular_font(12.0)),
                    );
                    if w::primary_button(
                        ui,
                        &p,
                        &self.t("backup.export"),
                        !st.path_input.trim().is_empty(),
                    ) {
                        export = true;
                    }
                });
                ui.add_space(8.0);
                w::section_label(ui, &p, &self.t("backup.import"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.import_path)
                            .hint_text(
                                self.t("native.export_ok")
                                    .split("{{")
                                    .next()
                                    .unwrap_or("path")
                                    .trim()
                                    .to_owned(),
                            )
                            .desired_width(400.0)
                            .font(regular_font(12.0)),
                    );
                    let can_import = !st.import_path.trim().is_empty() && write_lock.is_none();
                    if w::secondary_button(ui, &p, &self.t("backup.import"), can_import) {
                        import = true;
                    }
                });
                if write_lock.is_some() {
                    w::tiny(ui, &p, &self.t("backup.import_disabled_write_locked"));
                }
                if let Some((ok, msg)) = &st.status {
                    ui.add_space(6.0);
                    ui.label(RichText::new(msg).font(regular_font(12.0)).color(if *ok {
                        p.green
                    } else {
                        p.red
                    }));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if w::link_button(ui, &p, &self.t("native.logs")) {
                        open_folder = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::secondary_button(ui, &p, &self.t("common.close"), true) {
                            close = true;
                        }
                    });
                });
            });
        if open_folder {
            let dir = self.shared.lock().config_dir.clone();
            let _ = platform::open_folder(&dir);
        }
        if unlock_keep {
            self.unlock_keep_current();
            return;
        }
        if unlock_reset {
            self.confirm = Some(ConfirmState {
                title: self.t("backup.reset_and_unlock"),
                body: self.t("backup.reset_confirm_prompt"),
                confirm_label: self.t("backup.reset_confirm_action"),
                danger: true,
                action: ConfirmAction::UnlockReset,
            });
            return;
        }
        if export {
            let path = PathBuf::from(st.path_input.trim());
            let settings = self.settings();
            let config_dir = self.shared.lock().config_dir.clone();
            let res = (|| -> Result<(), String> {
                if crate::config::is_live_config_target(&path, &config_dir) {
                    return Err(
                        "refusing to overwrite a live config/state file; choose a backup path"
                            .to_owned(),
                    );
                }
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                }
                crate::config::save_settings(&path, &settings).map_err(|e| e.to_string())
            })();
            match res {
                Ok(()) => {
                    let msg = self.tf(
                        "native.export_ok",
                        &[("path", path.to_string_lossy().as_ref())],
                    );
                    st.status = Some((true, msg.clone()));
                    st.import_path = path.to_string_lossy().into_owned();
                    self.push_toast(msg, ToastKind::Ok);
                }
                Err(err) => {
                    let msg = self.tf("native.export_fail", &[("error", &err)]);
                    st.status = Some((false, msg.clone()));
                    self.push_toast(msg, ToastKind::Error);
                }
            }
        }
        if import {
            let path = PathBuf::from(st.import_path.trim());
            match crate::config::parse_imported_settings(&path) {
                Ok(_) => {
                    let body = self.t("backup.confirm_import");
                    self.confirm = Some(ConfirmState {
                        title: self.t("backup.import"),
                        body,
                        confirm_label: self.t("native.confirm"),
                        danger: false,
                        action: ConfirmAction::ImportBackup(path),
                    });
                }
                Err(err) => {
                    let msg = self.tf("native.import_fail", &[("error", &err)]);
                    st.status = Some((false, msg.clone()));
                    self.push_toast(msg, ToastKind::Error);
                }
            }
        }
        if close {
            // dropped (self.backup is already None)
        } else {
            self.backup = Some(st);
        }
    }

    fn dialog_confirm(&mut self, ctx: &egui::Context) {
        let Some(st) = self.confirm.as_ref() else {
            return;
        };
        let p = self.p;
        let title = st.title.clone();
        let body = st.body.clone();
        let confirm_label = st.confirm_label.clone();
        let danger = st.danger;
        let action = st.action.clone();
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.set_width(410.0);
                ui.add_space(4.0);
                ui.label(RichText::new(body).font(regular_font(13.0)).color(p.text));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, &self.t("common.cancel"), true) {
                        cancelled = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let clicked = if danger {
                            w::danger_button(ui, &p, &confirm_label, true)
                        } else {
                            w::primary_button(ui, &p, &confirm_label, true)
                        };
                        if clicked {
                            confirmed = true;
                        }
                    });
                });
            });
        if cancelled {
            self.confirm = None;
            return;
        }
        if !confirmed {
            return;
        }
        self.confirm = None;
        match action {
            ConfirmAction::DeleteProfile(id) => {
                let mut removed = false;
                self.patch(|s| {
                    let in_use = s.app_profiles.values().any(|v| v == &id)
                        || s.app_monitor_profiles.iter().any(|b| b.profile_id == id)
                        || s.monitor_profiles.iter().any(|m| m.profile_id == id);
                    if !in_use {
                        s.profiles.retain(|p| p.id != id);
                        removed = true;
                    }
                });
                if removed {
                    self.push_toast(self.t("profiles.deleted"), ToastKind::Ok);
                }
            }
            ConfirmAction::ResetStats => {
                if self.reset_stats_from_ui() {
                    self.push_toast(self.t("native.stats_reset_done"), ToastKind::Ok);
                }
            }
            ConfirmAction::ResetAllSettings => {
                self.patch(|s| *s = AppSettings::default());
                self.push_toast(self.t("native.saved"), ToastKind::Ok);
            }
            ConfirmAction::UnlockReset => {
                self.unlock_reset();
            }
            ConfirmAction::ImportBackup(path) => {
                match crate::config::parse_imported_settings(&path) {
                    Ok(imported) => {
                        self.patch(|s| *s = imported);
                        let msg = self.t("native.import_ok");
                        self.push_toast(msg, ToastKind::Ok);
                    }
                    Err(err) => {
                        let msg = self.tf("native.import_fail", &[("error", &err)]);
                        self.push_toast(msg, ToastKind::Error);
                    }
                }
            }
        }
    }
}
