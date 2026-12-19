//! eframe/egui user interface thread. The window is loaded on demand by the
//! tray runtime and exits when closed, freeing GPU/window memory while the
//! lightweight tray process stays resident.

pub mod dialogs;
pub mod tabs;
pub mod theme;
pub mod tray;
pub mod widgets;

use eframe::egui::{self, Color32, Frame, Key, Margin, Pos2, RichText, Sense, Vec2};
use smoothscroll_core::settings::{AppSettings, Theme};
use smoothscroll_platform as platform;
use smoothscroll_platform::RunningApp;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::i18n::I18n;
use crate::shared::{Shared, Tab, UiEvent, UiRequest};
use dialogs::OnboardingState;
use theme::Palette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiMode {
    Settings,
    TrayPanel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Ok,
    Error,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub born: Instant,
}

#[derive(Clone, Debug)]
pub struct TrayGeom {
    pub cursor: (i32, i32),
    pub work: (i32, i32, i32, i32),
    pub dpi: u32,
}

pub const TRAY_W: f32 = 384.0;
pub const TRAY_H: f32 = 492.0;
pub const SETTINGS_W: f32 = 1040.0;
pub const SETTINGS_H: f32 = 720.0;

pub struct SmoothApp {
    pub shared: Arc<Shared>,
    pub tx: Sender<UiEvent>,
    pub i18n: I18n,
    pub p: Palette,
    pub dark: bool,
    pub language: String,
    pub theme_pref: Theme,
    pub mode: UiMode,
    pub tab: Tab,
    pub toasts: Vec<Toast>,
    pub toast_seq: u64,
    pub onboarding: Option<OnboardingState>,
    pub onboarding_dismissed: bool,
    pub profile_editor: Option<dialogs::ProfileEditorState>,
    pub assign: Option<dialogs::AssignState>,
    pub excluded_add: Option<dialogs::ExcludedState>,
    pub confirm: Option<dialogs::ConfirmState>,
    pub backup: Option<dialogs::BackupState>,
    pub hotkey_recording: bool,
    pub hotkey_note: Option<String>,
    pub ab: dialogs::AbState,
    pub tray_geom: Option<TrayGeom>,
    pub focus_seen: bool,
    pub first_frame: bool,
    pub closed_sent: bool,
    pub quit_requested: bool,
    pub spawned_at: Instant,
    pub running_apps: Vec<RunningApp>,
    pub running_loaded_at: Option<Instant>,
    pub game_query: String,
    pub game_loaded_at: Option<Instant>,
    pub loading_apps: bool,
    pub last_hotkey_error: Option<String>,
    pub last_autostart_error: Option<String>,
    pub new_profile_seq: u32,
    pub list_version: u32,
    pub vertical_query: String,
    pub devices: Vec<smoothscroll_platform::InputDevice>,
    pub devices_loaded_at: Option<Instant>,
    pub logo: Option<egui::TextureHandle>,
    pub pending_scroll: Option<f32>,
    /// True when running as the on-demand UI child process: settings are
    /// persisted directly to disk and synced with the tray runtime via files.
    pub direct_save: bool,
    pub client_dirty: bool,
    /// Disk settings snapshot at the last successful load/save; the base for
    /// the UI diff-merge in `flush_client_save`.
    pub client_base: Option<AppSettings>,
    /// Failure streak for the debounced direct save (drives retry backoff and
    /// keeps error toasts from spamming on persistent disk errors).
    pub client_save_failures: u32,
    pub client_dirty_since: Option<Instant>,
    /// Earliest next save attempt after a failed direct save (backoff).
    pub client_retry_at: Option<Instant>,
    pub last_file_poll: Instant,
    pub last_settings_mtime: Option<SystemTime>,
    pub last_runtime_mtime: Option<SystemTime>,
    pub last_stats_mtime: Option<SystemTime>,
    pub last_ui_request_mtime: Option<SystemTime>,
}

impl SmoothApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Shared>,
        tx: Sender<UiEvent>,
        request: UiRequest,
        direct_save: bool,
    ) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let settings = shared.settings();
        let dark = resolve_dark(settings.theme, &cc.egui_ctx);
        let p = theme::palette(dark);
        theme::apply_style(&cc.egui_ctx, &p, dark);
        shared.set_ui_ctx(cc.egui_ctx.clone());
        let (mode, tray_geom, initial_tab) = match request {
            UiRequest::ShowTray { cursor, work, dpi } => (
                UiMode::TrayPanel,
                Some(TrayGeom { cursor, work, dpi }),
                Tab::Scroll,
            ),
            UiRequest::ShowSettings => (
                UiMode::Settings,
                None,
                Tab::parse(shared.lock().active_tab.id()),
            ),
        };
        let mode_str = match mode {
            UiMode::Settings => "settings",
            UiMode::TrayPanel => "tray",
        };
        shared.mark_ui_open(true, Some(mode_str));
        let i18n = I18n::new(&settings.language);
        let onboarding = if mode == UiMode::Settings && settings.onboarding_completed_at.is_none() {
            Some(OnboardingState::new())
        } else {
            None
        };
        let logo = Some(cc.egui_ctx.load_texture(
            "smoothscroll_logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [64, 64],
                include_bytes!("../../../../assets/icons/icon-64.rgba"),
            ),
            egui::TextureOptions::LINEAR,
        ));
        let pending_scroll = {
            let v = shared.lock().initial_scroll;
            if v > 0.0 {
                Some(v)
            } else {
                None
            }
        };
        let (settings_mtime, runtime_mtime, stats_mtime) = {
            let dir = shared.lock().config_dir.clone();
            (
                file_mtime(&dir.join("settings.json")),
                file_mtime(&dir.join("ui-runtime.json")),
                file_mtime(&dir.join("stats.json")),
            )
        };
        Self {
            shared,
            tx,
            i18n,
            p,
            dark,
            language: settings.language.clone(),
            theme_pref: settings.theme,
            mode,
            tab: initial_tab,
            toasts: Vec::new(),
            toast_seq: 0,
            onboarding,
            onboarding_dismissed: false,
            profile_editor: None,
            assign: None,
            excluded_add: None,
            confirm: None,
            backup: None,
            hotkey_recording: false,
            hotkey_note: None,
            ab: dialogs::AbState::new(),
            tray_geom,
            focus_seen: false,
            first_frame: true,
            closed_sent: false,
            quit_requested: false,
            spawned_at: Instant::now(),
            running_apps: Vec::new(),
            running_loaded_at: None,
            game_query: String::new(),
            game_loaded_at: None,
            loading_apps: false,
            last_hotkey_error: None,
            last_autostart_error: None,
            new_profile_seq: 0,
            list_version: 0,
            vertical_query: String::new(),
            devices: Vec::new(),
            devices_loaded_at: None,
            logo,
            pending_scroll,
            direct_save,
            client_dirty: false,
            client_base: Some(settings.clone()),
            client_save_failures: 0,
            client_dirty_since: None,
            client_retry_at: None,
            last_file_poll: Instant::now() - Duration::from_secs(10),
            last_settings_mtime: settings_mtime,
            last_runtime_mtime: runtime_mtime,
            last_stats_mtime: stats_mtime,
            last_ui_request_mtime: None,
        }
    }

    pub fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.i18n.tf(key, args)
    }

    pub fn push_toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        self.toasts.push(Toast {
            text: text.into(),
            kind,
            born: Instant::now(),
        });
        self.toast_seq = self.toast_seq.wrapping_add(1);
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    /// Mutate settings under the shared lock and notify the runtime when
    /// something actually changed. Returns true on change.
    pub fn patch(&mut self, f: impl FnOnce(&mut AppSettings)) -> bool {
        let changed = {
            let mut inner = self.shared.lock();
            let before = inner.settings.clone();
            f(&mut inner.settings);
            inner.settings.sanitize();
            let changed = inner.settings != before;
            if changed {
                let lang = inner.settings.language.clone();
                let theme = inner.settings.theme;
                drop(inner);
                self.language = lang;
                self.theme_pref = theme;
            }
            changed
        };
        if changed {
            if self.direct_save {
                let locked = self.shared.lock().write_lock.is_some();
                if !locked {
                    self.client_dirty = true;
                    self.client_dirty_since = Some(Instant::now());
                    // A fresh edit gets a fresh debounce window even if the
                    // previous save attempt is still in backoff.
                    self.client_retry_at = None;
                }
            } else {
                let _ = self.tx.send(UiEvent::SettingsChanged);
            }
        }
        changed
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
        let outcome = crate::config::update_settings(&paths, &base, |latest| {
            *latest = crate::config::merge_settings_diff(&base, &edited, latest);
        });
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
                self.client_dirty = false;
                self.client_save_failures = 0;
                self.client_dirty_since = None;
                self.client_retry_at = None;
                self.last_settings_mtime = mtime;
                self.shared.log(&format!(
                    "ui child saved settings enabled={} (merged)",
                    settings.enabled
                ));
            }
            Ok(crate::config::SettingsSaveOutcome::WriteLocked { write_lock }) => {
                // Disk cannot be written until the user unlocks: keep the edits
                // visible in memory, show the locked banner, and stop retrying.
                self.shared.lock().write_lock = write_lock;
                self.client_dirty = false;
                self.client_save_failures = 0;
                self.client_dirty_since = None;
                self.client_retry_at = None;
                self.shared
                    .log("ui child save skipped: settings file is write-locked");
            }
            Err(err) => {
                self.client_save_failures = self.client_save_failures.saturating_add(1);
                let backoff = crate::config::save_retry_backoff(self.client_save_failures);
                self.client_retry_at = Some(Instant::now() + backoff);
                self.shared.log(&format!(
                    "ui child save failed (attempt {}): {err}; retrying in {} ms",
                    self.client_save_failures,
                    backoff.as_millis()
                ));
                if self.client_save_failures == 1 {
                    // One toast per failure streak: persistent errors (disk
                    // full/read-only) must not flash a new toast every retry.
                    self.push_toast(
                        format!("{}: {err}", self.t("native.save_failed")),
                        ToastKind::Error,
                    );
                }
            }
        }
    }

    /// In the UI child process, pull changes made by the tray runtime (hotkey
    /// or tray toggle, current app, runtime status) and refresh the window.
    pub fn poll_client_files(&mut self, ctx: &egui::Context) {
        if !self.direct_save {
            return;
        }
        // Keep the 220 ms file-poll cadence alive even when the current tab
        // would otherwise repaint only every 500-800 ms (egui keeps the
        // smallest requested delay, so this only tightens the schedule).
        ctx.request_repaint_after(Duration::from_millis(220));
        if self.last_file_poll.elapsed() < Duration::from_millis(220) {
            return;
        }
        self.last_file_poll = Instant::now();
        let dir = self.shared.lock().config_dir.clone();
        let paths = crate::config::AppPaths::resolve(Some(dir.to_string_lossy().as_ref()));

        // Forwarded cross-process UI request (second launch / tray activation
        // while this window is already open): switch/focus this window.
        let req_mtime = file_mtime(&paths.ui_request);
        if req_mtime.is_some() && req_mtime != self.last_ui_request_mtime {
            if let Some(req) = crate::shared::UiRequestFile::read(&paths.ui_request) {
                self.last_ui_request_mtime = req_mtime;
                let req = req.into_request();
                let label = match &req {
                    UiRequest::ShowSettings => "settings",
                    UiRequest::ShowTray { .. } => "tray",
                };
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
                let mut inner = self.shared.lock();
                inner.os_reduce_motion = rt.os_reduce_motion;
                inner.runtime.hook_ok = rt.hook_ok;
                inner.runtime.hook_error = rt.hook_error;
                inner.runtime.hotkey_ok = rt.hotkey_ok;
                inner.runtime.hotkey_error = rt.hotkey_error;
                inner.runtime.compositor_active = rt.compositor_active;
                inner.runtime.pacer_label = rt.pacer_label;
                if rt.app_process.is_empty() {
                    inner.current_app = None;
                } else {
                    inner.current_app = Some(smoothscroll_platform::AppTarget {
                        process_name: rt.app_process,
                        display_name: rt.app_display,
                        ..Default::default()
                    });
                }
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
                    self.client_dirty = false;
                    self.client_save_failures = 0;
                    self.client_dirty_since = None;
                    self.client_retry_at = None;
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
                if let Ok(mut stats) =
                    serde_json::from_str::<smoothscroll_core::stats::DailyStats>(&text)
                {
                    let today = platform::local_date_string();
                    if stats.date != today {
                        stats = smoothscroll_core::stats::DailyStats::new(today);
                    }
                    self.last_stats_mtime = stats_mtime;
                    self.shared.lock().stats = stats;
                    ctx.request_repaint();
                }
            }
        }
    }

    pub fn settings(&self) -> AppSettings {
        self.shared.settings()
    }

    pub fn effective_dark(&self, ctx: &egui::Context) -> bool {
        resolve_dark(self.theme_pref, ctx)
    }

    pub fn apply_theme(&mut self, ctx: &egui::Context, force: bool) {
        let dark = self.effective_dark(ctx);
        if force || dark != self.dark {
            self.dark = dark;
            self.p = theme::palette(dark);
            theme::apply_style(ctx, &self.p, dark);
        }
    }

    pub fn sync_theme_and_locale(&mut self, ctx: &egui::Context) {
        let settings = self.shared.settings();
        if settings.language != self.language {
            self.language = settings.language.clone();
            self.i18n.set_locale(&self.language);
        }
        if settings.theme != self.theme_pref {
            self.theme_pref = settings.theme;
        }
        self.apply_theme(ctx, false);
    }

    /// Toggle start-with-Windows, calling the platform and rolling back on
    /// failure so the UI and registry never drift apart.
    pub fn set_autostart(&mut self, enabled: bool) {
        // HKCU Run autostart only makes sense for the default config dir: the
        // Run value stores just the exe path, so a portable/scratch
        // `--config-dir` run must never rewrite or delete the production entry.
        if !self.shared.lock().autostart_allowed {
            let msg = format!(
                "{}: autostart is only managed for the default config directory",
                self.t("errors.autostart_failed")
            );
            self.last_autostart_error = Some(msg.clone());
            self.push_toast(msg, ToastKind::Error);
            return;
        }
        match platform::set_autostart(enabled) {
            Ok(()) => {
                self.patch(|s| s.start_with_os = enabled);
                self.last_autostart_error = None;
            }
            Err(err) => {
                let msg = format!("{}: {err}", self.t("errors.autostart_failed"));
                self.last_autostart_error = Some(msg.clone());
                self.push_toast(msg, ToastKind::Error);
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

    pub fn now_unix_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    pub fn send_closed(&mut self) {
        if !self.closed_sent {
            self.closed_sent = true;
            if !self.direct_save {
                let _ = self.tx.send(UiEvent::Closed);
            }
        }
    }

    pub fn request_quit(&mut self, ctx: &egui::Context) {
        self.quit_requested = true;
        if self.direct_save {
            self.flush_client_save();
            let config_dir = self.shared.lock().config_dir.clone();
            let paths =
                crate::config::AppPaths::resolve(Some(config_dir.to_string_lossy().as_ref()));
            let instance = crate::config::tray_instance_key(&paths.config_dir);
            // New tray hosts only accept the cookieed message; also post the
            // legacy zero-cookie message so older/anonymous hosts still quit.
            if let Some(cookie) = crate::config::read_runtime_cookie(&paths) {
                let _ = platform::signal_runtime_quit_with_cookie_and_instance(cookie, &instance);
            }
            let _ = platform::signal_runtime_quit_with_cookie(0);
            let _ = platform::signal_runtime_quit();
        } else {
            let _ = self.tx.send(UiEvent::QuitRequested);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    pub fn close_self(&mut self, ctx: &egui::Context) {
        self.send_closed();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Switch the single root window from the tray panel to the full settings
    /// window without recreating the window/GL context.
    pub fn switch_to_settings(&mut self, ctx: &egui::Context) {
        if self.mode == UiMode::Settings {
            return;
        }
        self.mode = UiMode::Settings;
        self.focus_seen = false;
        self.shared.mark_ui_open(true, Some("settings"));
        let commands = [
            egui::ViewportCommand::Decorations(true),
            egui::ViewportCommand::Resizable(true),
            egui::ViewportCommand::MinInnerSize(Vec2::new(900.0, 600.0)),
            egui::ViewportCommand::InnerSize(Vec2::new(SETTINGS_W, SETTINGS_H)),
            egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal),
            egui::ViewportCommand::Title("SmoothScroll".to_owned()),
            egui::ViewportCommand::Focus,
        ];
        for cmd in commands {
            ctx.send_viewport_cmd(cmd);
        }
        self.activate_window(None, ctx);
        if self.onboarding.is_none()
            && !self.onboarding_dismissed
            && self.settings().onboarding_completed_at.is_none()
        {
            self.onboarding = Some(OnboardingState::new());
        }
        ctx.request_repaint();
    }

    /// Switch back to the compact always-on-top tray panel and position it at
    /// the supplied cursor/work-area geometry (or the last known geometry).
    pub fn switch_to_tray(&mut self, ctx: &egui::Context, geom: Option<TrayGeom>) {
        if let Some(g) = geom {
            self.tray_geom = Some(g);
        }
        self.mode = UiMode::TrayPanel;
        self.focus_seen = false;
        self.spawned_at = Instant::now();
        self.shared.mark_ui_open(true, Some("tray"));
        let size = Vec2::new(TRAY_W, TRAY_H);
        let pos = self.tray_geom.as_ref().map(|g| tray_position(g, size));
        let mut commands = vec![
            egui::ViewportCommand::Decorations(false),
            egui::ViewportCommand::Resizable(false),
            egui::ViewportCommand::MinInnerSize(size),
            egui::ViewportCommand::MaxInnerSize(size),
            egui::ViewportCommand::InnerSize(size),
            egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop),
            egui::ViewportCommand::Title("SmoothScroll".to_owned()),
            egui::ViewportCommand::Focus,
        ];
        if let Some(pos) = pos {
            commands.push(egui::ViewportCommand::OuterPosition(pos));
        }
        for cmd in commands {
            ctx.send_viewport_cmd(cmd);
        }
        let topmost = self.shared.lock().topmost;
        self.activate_window(Some(topmost), ctx);
        ctx.request_repaint();
    }

    /// Bring the window to the foreground for tray clicks / test launches.
    /// When `topmost` is true, set HWND_TOPMOST so screenshots on a locked
    /// desktop still capture the window above the harness.
    pub fn activate_window(&self, topmost: Option<bool>, ctx: &egui::Context) {
        let topmost = topmost.unwrap_or_else(|| self.shared.lock().topmost);
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        #[cfg(windows)]
        {
            // `ViewportCommand::Focus` is handled on the next winit event; an
            // explicit SetForegroundWindow/SetWindowPos helps when the window
            // was spawned from the tray thread under the Windows foreground
            // lock.
            let _ = topmost;
        }
    }

    pub fn handle_requests(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        while let Some(req) = self.shared.take_ui_request() {
            match req {
                UiRequest::ShowSettings => {
                    if self.mode == UiMode::TrayPanel {
                        self.switch_to_settings(ctx);
                    } else {
                        self.activate_window(None, ctx);
                    }
                    // `ViewportCommand::Focus` alone can be blocked by the
                    // Windows foreground lock when a second launch or tray
                    // event is forwarded to an already-open settings window.
                    let topmost = self.shared.lock().topmost;
                    activate_native(frame, topmost);
                }
                UiRequest::ShowTray { cursor, work, dpi } => {
                    self.switch_to_tray(ctx, Some(TrayGeom { cursor, work, dpi }));
                }
            }
        }
        if self.first_frame {
            self.first_frame = false;
            activate_native(frame, self.shared.lock().topmost);
            if self.mode == UiMode::TrayPanel {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        // Refresh the foreground app and window title state.
        let _ = frame;
    }

    /// Process global keyboard capture for the hotkey recorder and close
    /// dialogs with Escape. Runs in `logic` so keys don't leak into widgets.
    pub fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if self.hotkey_recording {
            let events = ctx.input(|i| i.events.clone());
            for ev in events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = ev
                {
                    if key == Key::Escape {
                        self.hotkey_recording = false;
                        self.hotkey_note = None;
                        break;
                    }
                    if is_modifier_only(key) {
                        continue;
                    }
                    let Some(name) = accelerator_key_name(key) else {
                        continue;
                    };
                    let mut parts: Vec<&str> = Vec::new();
                    if modifiers.ctrl {
                        parts.push("Ctrl");
                    }
                    if modifiers.alt {
                        parts.push("Alt");
                    }
                    if modifiers.shift {
                        parts.push("Shift");
                    }
                    if modifiers.mac_cmd || modifiers.command && !modifiers.ctrl {
                        // On Windows `command` mirrors ctrl; ignore.
                    }
                    let has_mod = !parts.is_empty();
                    let is_fn = name.starts_with('F') && name[1..].parse::<u8>().is_ok();
                    if !has_mod && !is_fn {
                        self.hotkey_note = Some(self.t("native.hotkey_note_modifier"));
                        continue;
                    }
                    parts.push(&name);
                    let accelerator = parts.join("+");
                    let changed = self.patch(|s| {
                        s.hotkey_accelerator = accelerator.clone();
                        s.enable_global_hotkey = true;
                    });
                    self.hotkey_recording = false;
                    self.hotkey_note = None;
                    if changed {
                        self.push_toast(self.t("native.hotkey_saved"), ToastKind::Ok);
                    }
                    break;
                }
            }
        } else {
            ctx.input(|i| {
                if i.key_pressed(Key::Escape) {
                    // handled by close_self / dialogs in ui pass
                }
            });
        }
    }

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

    pub fn render_toasts(&mut self, ctx: &egui::Context) {
        self.toasts
            .retain(|t| t.born.elapsed() < Duration::from_millis(4200));
        if self.toasts.is_empty() {
            return;
        }
        let p = self.p;
        egui::Area::new(egui::Id::unique("smoothscroll_toasts"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-18.0, -18.0))
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.with_layout(egui::Layout::bottom_up(egui::Align::RIGHT), |ui| {
                    for toast in self.toasts.iter().rev() {
                        let age = toast.born.elapsed().as_secs_f32();
                        let alpha = if age > 3.7 {
                            ((4.2 - age) / 0.5).clamp(0.0, 1.0)
                        } else {
                            (age / 0.18).clamp(0.0, 1.0)
                        };
                        let (fg, bg) = match toast.kind {
                            ToastKind::Info => (p.text, p.card),
                            ToastKind::Ok => (p.green, p.green_soft),
                            ToastKind::Error => (p.red, p.red_soft),
                        };
                        let bg = bg.gamma_multiply(alpha.max(0.92));
                        Frame::new()
                            .fill(bg)
                            .stroke(egui::Stroke::new(
                                1.0,
                                match toast.kind {
                                    ToastKind::Info => p.border_strong,
                                    ToastKind::Ok => p.green.gamma_multiply(0.5),
                                    ToastKind::Error => p.red.gamma_multiply(0.5),
                                },
                            ))
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .shadow(egui::Shadow {
                                offset: [0, 4],
                                blur: 14,
                                spread: 0,
                                color: Color32::from_black_alpha(90),
                            })
                            .show(ui, |ui| {
                                ui.set_max_width(380.0);
                                ui.horizontal(|ui| {
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(rect.center(), 4.0, fg);
                                    ui.label(
                                        RichText::new(&toast.text)
                                            .font(theme::regular_font(12.5))
                                            .color(if toast.kind == ToastKind::Info {
                                                p.text
                                            } else {
                                                fg
                                            }),
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            });
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    pub fn load_running_apps(&mut self, force: bool) {
        let fresh = self
            .running_loaded_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(800));
        if fresh && !force {
            return;
        }
        self.loading_apps = true;
        self.running_apps = platform::list_running_apps();
        self.running_loaded_at = Some(Instant::now());
        self.loading_apps = false;
        self.list_version = self.list_version.wrapping_add(1);
    }
}

pub fn run(shared: Arc<Shared>, tx: Sender<UiEvent>) {
    run_inner(shared, tx, false);
}

/// Run the on-demand UI child process. Settings are persisted straight to the
/// config file and the tray runtime picks them up by polling the file; this
/// keeps the background runtime tiny and lets the OS reclaim all UI/GL memory
/// the moment the window closes.
pub fn run_client(shared: Arc<Shared>, tx: Sender<UiEvent>) {
    run_inner(shared, tx, true);
}

fn run_inner(shared: Arc<Shared>, tx: Sender<UiEvent>, direct_save: bool) {
    let request = shared.take_ui_request().unwrap_or(UiRequest::ShowSettings);
    shared.log(&format!(
        "ui {} start request={:?}",
        if direct_save { "child" } else { "thread" },
        match &request {
            UiRequest::ShowSettings => "settings",
            UiRequest::ShowTray { .. } => "tray",
        }
    ));
    let options = build_options(&request, &shared);
    let shared_for_app = shared.clone();
    let tx_for_app = tx.clone();
    let request_for_app = request.clone();
    let result = eframe::run_native(
        "SmoothScroll",
        options,
        Box::new(move |cc| {
            Ok(Box::new(SmoothApp::new(
                cc,
                shared_for_app,
                tx_for_app,
                request_for_app,
                direct_save,
            )))
        }),
    );
    match &result {
        Ok(()) => shared.log("ui: run_native returned Ok; exiting"),
        Err(err) => shared.log(&format!("eframe run_native failed: {err}")),
    }
    shared.mark_ui_open(false, None);
}

fn file_mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

fn build_options(request: &UiRequest, shared: &Shared) -> eframe::NativeOptions {
    let icon = egui::IconData {
        rgba: include_bytes!("../../../../assets/icons/icon-128.rgba").to_vec(),
        width: 128,
        height: 128,
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("SmoothScroll")
        .with_icon(Arc::new(icon))
        .with_visible(true)
        .with_app_id("SmoothScroll");
    let mut centered = true;
    match request {
        UiRequest::ShowTray { cursor, work, dpi } => {
            let geom = TrayGeom {
                cursor: *cursor,
                work: *work,
                dpi: *dpi,
            };
            centered = false;
            let size = Vec2::new(TRAY_W, TRAY_H);
            let pos = tray_position(&geom, size);
            viewport = viewport
                .with_decorations(false)
                .with_resizable(false)
                .with_inner_size(size)
                .with_min_inner_size(size)
                .with_max_inner_size(size)
                .with_always_on_top()
                .with_position(pos);
        }
        UiRequest::ShowSettings => {
            let min = Vec2::new(900.0, 600.0);
            let size = Vec2::new(SETTINGS_W, SETTINGS_H);
            viewport = viewport
                .with_decorations(true)
                .with_resizable(true)
                .with_inner_size(size)
                .with_min_inner_size(min);
            let _ = shared;
        }
    }
    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered,
        event_loop_builder: Some(Box::new(|builder| {
            #[cfg(windows)]
            {
                use winit::platform::windows::EventLoopBuilderExtWindows;
                builder.with_any_thread(true);
            }
            #[cfg(not(windows))]
            {
                let _ = builder;
            }
        })),
        ..Default::default()
    }
}

/// Logical (egui-point) position for the tray panel near the click, clamped
/// to the monitor work area.
pub fn tray_position(geom: &TrayGeom, size: Vec2) -> Pos2 {
    let scale = (geom.dpi as f32 / 96.0).max(1.0);
    let cx = geom.cursor.0 as f32 / scale;
    let cy = geom.cursor.1 as f32 / scale;
    let wx = geom.work.0 as f32 / scale;
    let wy = geom.work.1 as f32 / scale;
    let ww = geom.work.2 as f32 / scale;
    let wh = geom.work.3 as f32 / scale;
    let x = (cx - size.x - 10.0).clamp(wx + 8.0, (wx + ww - size.x - 8.0).max(wx + 8.0));
    let y = (cy - size.y - 14.0).clamp(wy + 8.0, (wy + wh - size.y - 8.0).max(wy + 8.0));
    Pos2::new(x, y)
}

pub fn resolve_dark(theme: Theme, ctx: &egui::Context) -> bool {
    match theme {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => match ctx.system_theme() {
            Some(egui::Theme::Dark) => true,
            Some(egui::Theme::Light) => false,
            None => true,
        },
    }
}

fn is_modifier_only(_key: Key) -> bool {
    // egui reports modifiers only through `Modifiers`; key events are real keys.
    false
}

/// Map egui keys to the accelerator names accepted by `parse_hotkey`.
pub fn accelerator_key_name(key: Key) -> Option<String> {
    let name = key.name();
    let mapped = match name {
        "Escape" => "Esc".to_owned(),
        "Up" => "Up".to_owned(),
        "Down" => "Down".to_owned(),
        "Left" => "Left".to_owned(),
        "Right" => "Right".to_owned(),
        "Space" => "Space".to_owned(),
        "Enter" => "Enter".to_owned(),
        "Tab" => "Tab".to_owned(),
        "Backspace" => "Backspace".to_owned(),
        "Delete" => "Delete".to_owned(),
        "Insert" => "Insert".to_owned(),
        "Home" => "Home".to_owned(),
        "End" => "End".to_owned(),
        "PageUp" => "PageUp".to_owned(),
        "PageDown" => "PageDown".to_owned(),
        other => {
            if other.len() == 1 {
                let ch = other.chars().next().unwrap();
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_uppercase().to_string()
                } else {
                    return None;
                }
            } else if let Some(rest) = other.strip_prefix('F') {
                let n: u8 = rest.parse().ok()?;
                if (1..=24).contains(&n) {
                    other.to_owned()
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
    };
    Some(mapped)
}

#[cfg(windows)]
fn activate_native(frame: &mut eframe::Frame, topmost: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW,
    };
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(w) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(w.hwnd.get() as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        if topmost {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        } else {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
fn activate_native(_frame: &mut eframe::Frame, _topmost: bool) {}

impl eframe::App for SmoothApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.sync_theme_and_locale(ctx);
        self.handle_requests(ctx, frame);
        self.handle_keyboard(ctx);
        self.on_settings_external_change();
        self.poll_client_files(ctx);

        // Auto-start onboarding on a fresh install.
        if self.mode == UiMode::Settings
            && self.onboarding.is_none()
            && !self.onboarding_dismissed
            && self.profile_editor.is_none()
            && self.settings().onboarding_completed_at.is_none()
        {
            self.onboarding = Some(OnboardingState::new());
        }

        // Window close (X button / Alt+F4 / focus-loss close).
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.closed_sent {
                self.shared.log("ui: close_requested");
            }
            self.flush_client_save();
            self.send_closed();
        }
        if self.direct_save && self.client_dirty {
            let debounce_ready = self
                .client_dirty_since
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(150));
            let retry_ready = self.client_retry_at.is_none_or(|t| Instant::now() >= t);
            if debounce_ready && retry_ready {
                self.flush_client_save();
            } else {
                let retry_wait = self
                    .client_retry_at
                    .map(|t| t.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_millis(80));
                let debounce_wait = self
                    .client_dirty_since
                    .map(|t| Duration::from_millis(150).saturating_sub(t.elapsed()))
                    .unwrap_or(Duration::ZERO);
                let wait = retry_wait.max(debounce_wait).max(Duration::from_millis(40));
                ctx.request_repaint_after(wait);
            }
        }

        // Tray panel: close when focus is lost after it had focus, and close
        // on Escape. `--no-auto-close`/`--topmost` keeps it open for tests.
        if self.mode == UiMode::TrayPanel && !self.quit_requested {
            let no_auto = self.shared.lock().no_auto_close;
            let focused = ctx.input(|i| i.viewport().focused);
            if focused == Some(true) {
                self.focus_seen = true;
            }
            if !no_auto && self.focus_seen && focused == Some(false) {
                self.close_self(ctx);
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.close_self(ctx);
            }
        }
        if self.mode == UiMode::Settings && ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.hotkey_recording {
                // handled above
            } else if self.confirm.is_some() {
                self.confirm = None;
            } else if self.profile_editor.is_some() {
                self.profile_editor = None;
            } else if self.assign.is_some() {
                self.assign = None;
            } else if self.excluded_add.is_some() {
                self.excluded_add = None;
            } else if self.backup.is_some() {
                self.backup = None;
            } else if self.onboarding.is_some() {
                self.dismiss_onboarding();
            }
        }

        // Keep the clock-sensitive screens (toasts, stats, onboarding) alive.
        if !self.toasts.is_empty()
            || self.onboarding.is_some()
            || (self.mode == UiMode::Settings && self.tab == Tab::Stats)
            || (self.mode == UiMode::Settings && self.tab == Tab::About)
        {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else if self.mode == UiMode::Settings {
            ctx.request_repaint_after(Duration::from_millis(800));
        } else {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = self.p;
        match self.mode {
            UiMode::TrayPanel => {
                egui::CentralPanel::default()
                    .frame(Frame::new().fill(p.sidebar))
                    .show(ui, |ui| {
                        self.tray_panel_ui(ui);
                    });
            }
            UiMode::Settings => {
                egui::Panel::left("smoothscroll_sidebar")
                    .resizable(false)
                    .exact_size(214.0)
                    .frame(
                        Frame::new()
                            .fill(p.sidebar)
                            .inner_margin(Margin::symmetric(12, 16)),
                    )
                    .show(ui, |ui| {
                        self.sidebar_ui(ui);
                    });
                egui::CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(26, 20)),
                    )
                    .show(ui, |ui| {
                        self.settings_content_ui(ui);
                    });
            }
        }
        self.render_toasts(&ctx);
        if self.mode == UiMode::Settings {
            self.render_dialogs(&ctx);
        }
    }
}
