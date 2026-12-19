//! eframe/egui user interface thread. The window is loaded on demand by the
//! tray runtime and exits when closed, freeing GPU/window memory while the
//! lightweight tray process stays resident.

pub mod dialogs;
pub mod logic;
pub mod sync;
pub mod tabs;
pub mod theme;
pub mod tray;
pub mod widgets;

use eframe::egui::{self, Color32, Frame, Key, Margin, RichText, Sense, Vec2};
use smoothscroll_core::settings::{AppSettings, Theme};
use smoothscroll_platform as platform;
use smoothscroll_platform::RunningApp;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::i18n::I18n;
use crate::shared::{Shared, Tab, UiRequest};
use dialogs::OnboardingState;
use theme::Palette;

pub use logic::{accelerator_key_name, resolve_dark, tray_position, TrayGeom, TRAY_H, TRAY_W};
pub(crate) use sync::file_mtime;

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

pub const SETTINGS_W: f32 = 1040.0;
pub const SETTINGS_H: f32 = 720.0;

/// Idle fallback repaint cadences for the frame loop tail in `logic()`.
///
/// Runtime-originated writes (settings save/reload, stats save/reset,
/// `ui-runtime.json` snapshot, forwarded request) wake the UI child
/// immediately through the named UI wake event and `Shared::wake_ui`; these
/// timers only bound missed-signal latency. Toasts/onboarding keep the
/// clock/animation cadence, data-backed tabs (Stats/About) and the tray panel
/// fall back at ~1.25 fps, and the remaining settings screens idle at ~1 fps.
const UI_REPAINT_CLOCK_INTERVAL: Duration = Duration::from_millis(250);
const UI_REPAINT_DATA_INTERVAL: Duration = Duration::from_millis(800);
const UI_REPAINT_SETTINGS_INTERVAL: Duration = Duration::from_millis(1000);
const UI_REPAINT_TRAY_INTERVAL: Duration = Duration::from_millis(800);

pub struct SmoothApp {
    pub shared: Arc<Shared>,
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
    /// Cached snapshot of the shared settings for cheap UI reads: every
    /// `self.settings()` call clones only this `Arc` instead of the full
    /// `AppSettings` under the shared lock. Refreshed at frame/poll boundaries
    /// (`logic`/`ui`) and immediately by `patch`; updated after known external
    /// writes (client save/poll, unlock actions). Never mutate in place.
    pub settings_cache: Arc<AppSettings>,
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
        let settings_cache = Arc::new(settings.clone());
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
            client_base: Some(settings),
            settings_cache,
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
        let (changed, language, theme, snapshot) = {
            let mut inner = self.shared.lock();
            let before = inner.settings.clone();
            f(&mut inner.settings);
            inner.settings.sanitize();
            let changed = inner.settings != before;
            // Keep the cached snapshot in sync with the shared state, even if
            // the closure ended up a no-op on stale cache contents.
            let snapshot = if changed || inner.settings != *self.settings_cache {
                Some(Arc::new(inner.settings.clone()))
            } else {
                None
            };
            let language = changed.then(|| inner.settings.language.clone());
            let theme = changed.then_some(inner.settings.theme);
            (changed, language, theme, snapshot)
        };
        if let Some(language) = language {
            self.language = language;
        }
        if let Some(theme) = theme {
            self.theme_pref = theme;
        }
        if let Some(snapshot) = snapshot {
            self.settings_cache = snapshot;
        }
        if changed {
            self.mark_client_dirty();
        }
        changed
    }

    /// Cheap cached settings snapshot (`Arc` clone, no lock and no full
    /// `AppSettings` clone). The cache is refreshed at frame/poll boundaries
    /// and immediately by [`Self::patch`], so UI reads see the latest state.
    pub fn settings(&self) -> Arc<AppSettings> {
        Arc::clone(&self.settings_cache)
    }

    /// Refresh the cached settings snapshot from the shared state when it
    /// differs. Comparing under the lock avoids cloning `AppSettings` on the
    /// common path where nothing changed (one lock + compare per call instead
    /// of a full clone per `self.settings()` call).
    pub fn refresh_settings_cache(&mut self) {
        let inner = self.shared.lock();
        if inner.settings == *self.settings_cache {
            return;
        }
        let latest = Arc::new(inner.settings.clone());
        drop(inner);
        self.settings_cache = latest;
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
        self.refresh_settings_cache();
        if self.settings_cache.language != self.language {
            self.language = self.settings_cache.language.clone();
            self.i18n.set_locale(&self.language);
        }
        if self.settings_cache.theme != self.theme_pref {
            self.theme_pref = self.settings_cache.theme;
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

    pub fn now_unix_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    pub fn close_self(&mut self, ctx: &egui::Context) {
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
        self.activate_window(ctx);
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
        self.activate_window(ctx);
        ctx.request_repaint();
    }

    /// Bring the window to the foreground for tray clicks / test launches.
    /// Native foreground/topmost activation (when needed) is done separately
    /// through `activate_native`.
    pub fn activate_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    pub fn handle_requests(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        while let Some(req) = self.shared.take_ui_request() {
            match req {
                UiRequest::ShowSettings => {
                    if self.mode == UiMode::TrayPanel {
                        self.switch_to_settings(ctx);
                    } else {
                        self.activate_window(ctx);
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

pub fn run(shared: Arc<Shared>) {
    run_inner(shared, false);
}

/// Run the on-demand UI child process. Settings are persisted straight to the
/// config file and the tray runtime picks them up by polling the file; this
/// keeps the background runtime tiny and lets the OS reclaim all UI/GL memory
/// the moment the window closes.
pub fn run_client(shared: Arc<Shared>) {
    run_inner(shared, true);
}

fn run_inner(shared: Arc<Shared>, direct_save: bool) {
    let request = shared.take_ui_request().unwrap_or(UiRequest::ShowSettings);
    shared.log(&format!(
        "ui {} start request={:?}",
        if direct_save { "child" } else { "thread" },
        logic::ui_request_label(&request)
    ));
    let options = build_options(&request);
    let shared_for_app = shared.clone();
    let request_for_app = request.clone();
    let result = eframe::run_native(
        "SmoothScroll",
        options,
        Box::new(move |cc| {
            Ok(Box::new(SmoothApp::new(
                cc,
                shared_for_app,
                request_for_app,
                direct_save,
            )))
        }),
    );
    match &result {
        Ok(()) => shared.log("ui: run_native returned Ok; exiting"),
        Err(err) => shared.log(&format!("eframe run_native failed: {err}")),
    }
    shared.clear_ui_ctx();
}

fn build_options(request: &UiRequest) -> eframe::NativeOptions {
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

fn activate_native(frame: &mut eframe::Frame, topmost: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(w) = handle.as_raw() else {
        return;
    };
    platform::activate_raw_window(w.hwnd.get(), topmost);
}

impl eframe::App for SmoothApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.sync_theme_and_locale(ctx);
        self.handle_requests(ctx, frame);
        self.handle_keyboard(ctx);
        self.on_settings_external_change();
        self.poll_client_files(ctx);
        // `poll_client_files` may reload settings written by the runtime.
        self.refresh_settings_cache();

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
            self.shared.log("ui: close_requested");
            self.flush_client_save();
        }
        self.drive_client_save(ctx);
        // A successful save stores the merged settings into the shared state.
        self.refresh_settings_cache();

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

        // Idle fallback repaint schedule. Runtime writes (settings save/reload,
        // stats save/reset, runtime snapshot, forwarded request) wake the UI
        // immediately and event paths refresh their own data; these timers keep
        // clock/animation overlays smooth while letting idle screens rest at
        // ~1–1.25 fps. egui input, toggle animations, A/B playback and pending
        // saves still request their own repaints.
        if !self.toasts.is_empty() || self.onboarding.is_some() {
            ctx.request_repaint_after(UI_REPAINT_CLOCK_INTERVAL);
        } else if self.mode == UiMode::Settings {
            if matches!(self.tab, Tab::Stats | Tab::About) {
                ctx.request_repaint_after(UI_REPAINT_DATA_INTERVAL);
            } else {
                ctx.request_repaint_after(UI_REPAINT_SETTINGS_INTERVAL);
            }
        } else {
            ctx.request_repaint_after(UI_REPAINT_TRAY_INTERVAL);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Safety net: rendering always sees the latest shared settings even if
        // a `logic` path mutated them outside `patch`/the refresh points above.
        self.refresh_settings_cache();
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
