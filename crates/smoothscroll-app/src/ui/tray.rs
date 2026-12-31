//! Compact tray quick panel (right-click the tray icon). Shares the single
//! root eframe window with the settings screen and switches mode in place.

use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use smoothscroll_core::routing;
use smoothscroll_core::settings::{display_process_name, AppSettings, PROFILE_DISABLED};
use smoothscroll_platform::AppTarget;

use super::theme::{bold_font, regular_font};
use super::widgets as w;
use super::SmoothApp;

impl SmoothApp {
    pub(crate) fn tray_panel_ui(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let ctx = ui.ctx().clone();
        let current = self.shared.lock().current_app.clone();

        Frame::new()
            .fill(p.sidebar)
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                // Header.
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo {
                        ui.add(
                            egui::Image::new((tex.id(), Vec2::new(38.0, 38.0)))
                                .alt_text("SmoothScroll"),
                        );
                    }
                    ui.vertical(|ui| {
                        ui.add_space(1.0);
                        ui.label(
                            RichText::new("SmoothScroll")
                                .font(bold_font(17.0))
                                .color(p.text),
                        );
                        ui.add_space(-4.0);
                        ui.label(
                            RichText::new(self.t("native.badge"))
                                .font(regular_font(10.5))
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close = egui::Button::new(
                            RichText::new("×").font(regular_font(13.0)).color(p.muted),
                        )
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(6)
                        .min_size(Vec2::new(26.0, 26.0));
                        let close_label = self.t("common.close");
                        let close_resp = ui.add(close).on_hover_text(close_label.clone());
                        // The painted glyph "×" is not a useful accessible
                        // name: expose the localized "Close" label instead.
                        close_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                close_label.as_str(),
                            )
                        });
                        if close_resp.clicked() {
                            self.close_self(&ctx);
                        }
                        w::status_pill(
                            ui,
                            &p,
                            settings.enabled,
                            self.t_ref(if settings.enabled {
                                "tray.status_on"
                            } else {
                                "tray.status_off"
                            }),
                        );
                    });
                });
                ui.add_space(12.0);

                // Current app card.
                let app_process = current.as_ref().map(|a| a.process_name.clone());
                let app_display = current
                    .as_ref()
                    .map(|a| {
                        if a.display_name.trim().is_empty()
                            || a.display_name.eq_ignore_ascii_case(&a.process_name)
                        {
                            display_process_name(&a.process_name)
                        } else {
                            a.display_name.clone()
                        }
                    })
                    .unwrap_or_else(|| self.t("native.unknown"));
                // Effective smoothing state for the current app, mirroring the
                // router's pass-through order (global kill switch, game mode,
                // Windows-native auto-disable, exclusions, app/app+monitor/
                // monitor profile bindings). Previously only
                // `app_profiles == Disabled` was checked, so the panel said
                // "Smoothing active" while the pill above said OFF or a game
                // mode / excluded / Windows-native app bypassed smoothing
                // (UI-3).
                let app_disabled = current.as_ref().is_some_and(|app| {
                    // The tray snapshot has no active input-device key, so
                    // per-device overrides (`device_profiles`) are not
                    // attributable to an app-level badge: pass `None`.
                    !current_app_smoothing_active(&settings, app, None)
                });
                w::card(ui, &p, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                        let painter = ui.painter_at(rect);
                        painter.circle_filled(rect.center(), 18.0, p.accent_soft);
                        let initial = app_display
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string();
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            initial,
                            bold_font(15.0),
                            p.accent,
                        );
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(app_display)
                                    .font(bold_font(14.0))
                                    .color(p.text),
                            );
                            ui.add_space(-3.0);
                            let sub = match &app_process {
                                Some(proc) => format!(
                                    "{} · {}",
                                    display_process_name(proc),
                                    if app_disabled {
                                        self.t_ref("tray.current_app.smoothing_off")
                                    } else {
                                        self.t_ref("tray.current_app.smoothing_on")
                                    }
                                ),
                                None => self.t("native.unknown"),
                            };
                            ui.label(RichText::new(sub).font(regular_font(11.0)).color(p.muted));
                        });
                    });
                    ui.add_space(6.0);
                    // App profile selector.
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(self.t("tray.current_app.profile"))
                                .font(regular_font(11.5))
                                .color(p.muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let mut opts: Vec<(String, String)> =
                                vec![(String::new(), self.t("tray.profile_default"))];
                            for prof in &settings.profiles {
                                opts.push((prof.id.clone(), prof.name.clone()));
                            }
                            opts.push((
                                PROFILE_DISABLED.to_owned(),
                                self.t("tray.profile_disabled"),
                            ));
                            let current_pid = app_process
                                .as_ref()
                                .and_then(|proc| settings.app_profile_entry(proc))
                                .map(|s| s.to_owned())
                                .unwrap_or_default();
                            let enabled = app_process.is_some();
                            if let Some(sel) = w::select(
                                ui,
                                &p,
                                "tray_app_profile",
                                &self.t("tray.profile_label"),
                                &current_pid,
                                &opts,
                                190.0,
                                enabled,
                            ) {
                                if let Some(proc) = app_process.clone() {
                                    self.patch(|s| {
                                        if sel.is_empty() {
                                            s.remove_app_profile(&proc);
                                        } else {
                                            s.set_app_profile(&proc, &sel);
                                        }
                                    });
                                    self.list_version = self.list_version.wrapping_add(1);
                                }
                            }
                        });
                    });
                });
                ui.add_space(10.0);

                // Master + autostart rows in one card.
                w::card(ui, &p, |ui| {
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        self.t_ref("tray.smooth_scrolling"),
                        None,
                        settings.enabled,
                        true,
                    ) {
                        self.patch(|s| s.enabled = v);
                    }
                    ui.add_space(2.0);
                    w::hsep(ui, &p);
                    ui.add_space(2.0);
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        self.t_ref("native.start_with_windows"),
                        None,
                        settings.start_with_os,
                        true,
                    ) {
                        self.set_autostart(v);
                    }
                });
                ui.add_space(10.0);

                let full = ui.available_width();
                let open_btn = egui::Button::new(
                    RichText::new(self.t("native.open_settings"))
                        .font(regular_font(13.5))
                        .color(p.on_accent),
                )
                .fill(p.accent)
                .corner_radius(9)
                .min_size(Vec2::new(full, 38.0));
                if ui.add(open_btn).clicked() {
                    self.switch_to_settings(&ctx);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let quit_btn = egui::Button::new(
                        RichText::new(self.t("native.quit"))
                            .font(regular_font(12.5))
                            .color(p.muted),
                    )
                    .fill(p.input)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(9)
                    .min_size(Vec2::new(84.0, 32.0));
                    if ui.add(quit_btn).clicked() {
                        self.request_quit(&ctx);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let rt = self.shared.lock().runtime.clone();
                        if rt.hook_ok {
                            w::pill(ui, self.t_ref("native.hook_ok"), p.green, p.green_soft);
                        } else if rt.hook_error.is_some() {
                            w::pill(ui, self.t_ref("native.hook_error"), p.red, p.red_soft);
                        } else {
                            // Pre-snapshot/default state: neither active nor a
                            // known failure; keep the tray consistent with the
                            // sidebar and About tab.
                            w::pill(ui, self.t_ref("native.hook_unknown"), p.muted, p.card_soft);
                        }
                    });
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(self.t("native.tray_hint"))
                        .font(regular_font(10.5))
                        .color(p.faint),
                );
            });
    }
}

/// Whether smoothing is effectively active for the app currently under the
/// cursor, mirroring the pass-through order of
/// `smoothscroll_core::routing::resolve_route`:
/// elevated target -> device bypass -> global kill switch -> game mode ->
/// Windows-native auto-disable -> legacy exclusions -> app+monitor > app >
/// monitor > global profile bindings.
///
/// `device_mode` models a per-input-device override (`DeviceProfile.enabled`):
/// `Some(false)` bypasses everything; `Some(true)` force-enables past the
/// global switch, Windows-native, exclusion and disabled-profile checks (but
/// not game mode, matching the router). The runtime snapshot
/// (`SharedInner::current_app`) carries no active input-device key, so the
/// tray passes `None`; per-device overrides are not attributable to an
/// app-level badge.
fn current_app_smoothing_active(
    settings: &AppSettings,
    app: &AppTarget,
    device_mode: Option<bool>,
) -> bool {
    // Elevated targets are never injected (the router passes them through
    // before any settings or device check, so even a force-enabled device
    // cannot override it).
    if app.is_elevated {
        return false;
    }
    if device_mode == Some(false) {
        return false;
    }
    let device_forced = device_mode == Some(true);
    // Global kill switch.
    if !settings.enabled && !device_forced {
        return false;
    }
    // Game mode keeps raw input in known/custom games.
    if settings.is_game(&app.process_name) {
        return false;
    }
    // Built-in Windows apps with native smooth scrolling.
    if settings.auto_disable_windows_apps
        && app.is_windows_app
        && !settings.force_enable_all_apps
        && !device_forced
    {
        return false;
    }
    // Legacy exclusions list.
    if !device_forced && settings.is_excluded(&app.process_name) {
        return false;
    }
    // App+monitor > app > monitor > global bindings.
    match routing::resolve_profile_choice(settings, &app.process_name, &app.monitor_device) {
        routing::ProfileChoice::Disabled | routing::ProfileChoice::MonitorDisabled
            if !device_forced =>
        {
            false
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoothscroll_core::settings::{AppMonitorProfile, MonitorProfile, ScrollProfile};

    fn app(process: &str, monitor: &str, windows_app: bool) -> AppTarget {
        AppTarget {
            hwnd: 1,
            pid: 100,
            process_name: process.to_owned(),
            display_name: String::new(),
            title: String::new(),
            exe_path: None,
            monitor_device: monitor.to_owned(),
            monitor_friendly: String::new(),
            monitor_height_px: 1080.0,
            is_elevated: false,
            is_windows_app: windows_app,
        }
    }

    fn profile(id: &str, name: &str) -> ScrollProfile {
        ScrollProfile {
            id: id.to_owned(),
            name: name.to_owned(),
            ..Default::default()
        }
    }

    fn monitor_binding(profile_id: &str) -> MonitorProfile {
        MonitorProfile {
            device_name: "\\\\.\\DISPLAY1".to_owned(),
            friendly_name: String::new(),
            profile_id: profile_id.to_owned(),
            ..Default::default()
        }
    }

    /// UI-3: the tray panel's current-app smoothing text follows the global
    /// switch, game mode, Windows-native auto-disable and exclusions — not
    /// only `app_profiles == Disabled`.
    #[test]
    fn tray_current_app_state_follows_global_game_windows_and_exclusion_rules() {
        let chrome = app("chrome.exe", "\\\\.\\DISPLAY1", false);
        let s = AppSettings::default();
        assert!(
            current_app_smoothing_active(&s, &chrome, None),
            "default settings: smoothing active"
        );

        // Global kill switch.
        let mut off = s.clone();
        off.enabled = false;
        assert!(!current_app_smoothing_active(&off, &chrome, None));

        // Game mode: default known game, custom entry, and disabled game mode.
        let game = app("cs2.exe", "\\\\.\\DISPLAY1", false);
        assert!(!current_app_smoothing_active(&s, &game, None));
        let mut game_off = s.clone();
        game_off.game_mode_enabled = false;
        assert!(current_app_smoothing_active(&game_off, &game, None));
        let mut custom_game = s.clone();
        custom_game
            .game_mode_known_apps
            .push("HollowKnight.exe".to_owned());
        assert!(!current_app_smoothing_active(
            &custom_game,
            &app("hollowknight.exe", "\\\\.\\DISPLAY1", false),
            None
        ));

        // Legacy exclusions list.
        let mut excluded = s.clone();
        excluded.excluded_apps.push("Chrome.EXE".to_owned());
        assert!(!current_app_smoothing_active(&excluded, &chrome, None));

        // Windows-native auto-disable only applies to targets flagged as
        // built-in Windows apps and never when force-enabled.
        let native = app("notepad.exe", "\\\\.\\DISPLAY1", true);
        assert!(!current_app_smoothing_active(&s, &native, None));
        assert!(
            current_app_smoothing_active(&s, &app("notepad.exe", "\\\\.\\DISPLAY1", false), None),
            "the auto-disable check requires the is_windows_app flag"
        );
        let mut auto_off = s.clone();
        auto_off.auto_disable_windows_apps = false;
        assert!(current_app_smoothing_active(&auto_off, &native, None));
        let mut forced = s.clone();
        forced.force_enable_all_apps = true;
        assert!(current_app_smoothing_active(&forced, &native, None));
    }

    /// UI-3: per-app, per-monitor and per-app+monitor bindings resolve in the
    /// same precedence order as the router.
    #[test]
    fn tray_current_app_state_follows_profile_bindings_per_monitor() {
        let chrome = app("chrome.exe", "\\\\.\\DISPLAY1", false);
        let chrome_display2 = app("chrome.exe", "\\\\.\\DISPLAY2", false);
        let other = app("notepad.exe", "\\\\.\\DISPLAY1", false);
        let mut s = AppSettings::default();
        s.profiles.push(profile("fast", "Fast"));
        s.profiles.push(profile("slow", "Slow"));

        // App binding to a real profile -> active; disabled sentinel -> off.
        // `sanitize()` stores canonical process keys (lowercase, no `.exe`),
        // so the fixtures use the same canonical form.
        s.app_profiles
            .insert("chrome".to_owned(), "fast".to_owned());
        assert!(current_app_smoothing_active(&s, &chrome, None));
        s.app_profiles
            .insert("chrome".to_owned(), PROFILE_DISABLED.to_owned());
        assert!(!current_app_smoothing_active(&s, &chrome, None));
        assert!(
            current_app_smoothing_active(&s, &other, None),
            "other apps stay active"
        );

        // App+monitor binding wins over the app binding on that monitor only.
        s.app_monitor_profiles.push(AppMonitorProfile {
            process_name: "chrome".to_owned(),
            device_name: "\\\\.\\DISPLAY1".to_owned(),
            friendly_name: String::new(),
            profile_id: "fast".to_owned(),
            ..Default::default()
        });
        assert!(current_app_smoothing_active(&s, &chrome, None));
        assert!(!current_app_smoothing_active(&s, &chrome_display2, None));

        // A disabled app+monitor binding wins over an active app binding on
        // that monitor.
        s.app_monitor_profiles[0].profile_id = PROFILE_DISABLED.to_owned();
        s.app_profiles
            .insert("chrome".to_owned(), "fast".to_owned());
        assert!(!current_app_smoothing_active(&s, &chrome, None));
        assert!(current_app_smoothing_active(&s, &chrome_display2, None));

        // Monitor-only bindings: Disabled -> MonitorDisabled (off), a real
        // profile -> on; app bindings still take precedence over monitor ones.
        let mut m = AppSettings::default();
        m.profiles.push(profile("fast", "Fast"));
        m.monitor_profiles.push(monitor_binding(PROFILE_DISABLED));
        assert!(!current_app_smoothing_active(&m, &chrome, None));
        assert!(current_app_smoothing_active(&m, &chrome_display2, None));
        m.monitor_profiles[0].profile_id = "fast".to_owned();
        assert!(current_app_smoothing_active(&m, &chrome, None));
        m.app_profiles
            .insert("chrome".to_owned(), PROFILE_DISABLED.to_owned());
        assert!(!current_app_smoothing_active(&m, &chrome, None));
    }

    /// UI-3: per-device overrides follow `resolve_route`'s rules (bypass wins
    /// over everything; force-enable lifts every bypass except game mode).
    #[test]
    fn tray_current_app_state_models_device_overrides_like_the_router() {
        let chrome = app("chrome.exe", "\\\\.\\DISPLAY1", false);
        let game = app("cs2.exe", "\\\\.\\DISPLAY1", false);
        let native = app("notepad.exe", "\\\\.\\DISPLAY1", true);
        let s = AppSettings::default();

        // Device bypass wins over everything.
        assert!(!current_app_smoothing_active(&s, &chrome, Some(false)));
        let mut off = s.clone();
        off.enabled = false;
        assert!(!current_app_smoothing_active(&off, &chrome, Some(false)));

        // Elevated targets always pass through, even for a force-enabled
        // device, matching `resolve_route`'s TargetElevated check.
        let elevated = AppTarget {
            is_elevated: true,
            ..app("taskmgr.exe", "\\\\.\\DISPLAY1", false)
        };
        assert!(!current_app_smoothing_active(&s, &elevated, None));
        assert!(!current_app_smoothing_active(&s, &elevated, Some(true)));

        // Device force-enable lifts the global switch, Windows-native,
        // exclusions and disabled bindings...
        assert!(current_app_smoothing_active(&off, &chrome, Some(true)));
        assert!(current_app_smoothing_active(&s, &native, Some(true)));
        let mut excluded = s.clone();
        excluded.excluded_apps.push("chrome.exe".to_owned());
        assert!(current_app_smoothing_active(&excluded, &chrome, Some(true)));
        let mut disabled = s.clone();
        disabled
            .app_profiles
            .insert("chrome".to_owned(), PROFILE_DISABLED.to_owned());
        assert!(current_app_smoothing_active(&disabled, &chrome, Some(true)));
        // ...but not game mode, matching `resolve_route`.
        assert!(!current_app_smoothing_active(&s, &game, Some(true)));
    }

    /// UI-3 cross-check: for a plain vertical wheel with no modifiers, the
    /// tray's app-level effective state must equal the router's own `capture`
    /// decision over the whole matrix of app-routing settings, so the badge
    /// cannot drift from `smoothscroll_core::routing::resolve_route`.
    ///
    /// Output-mode policy (`Raw`, which still captures configured conversions)
    /// and axis/modifier/touchpad-specific passes are intentionally outside
    /// the app-level badge, so the matrix keeps Smooth pulses / Whole notches.
    #[test]
    fn tray_current_app_state_matches_resolve_route_for_plain_wheel() {
        use smoothscroll_core::mode::{Axis, InputSource};
        use smoothscroll_core::routing::{resolve_route, Modifiers, RouteInput};
        use smoothscroll_core::settings::{canonical_process_key, WheelOutputMode};

        let mut checked = 0usize;
        for enabled in [true, false] {
            for is_game in [false, true] {
                for game_mode in [true, false] {
                    for windows_app in [false, true] {
                        for auto_disable in [true, false] {
                            for force_all in [false, true] {
                                for excluded in [false, true] {
                                    for app_binding in ["", "fast", PROFILE_DISABLED] {
                                        for monitor_case in ["", "fast", PROFILE_DISABLED] {
                                            for app_monitor in ["", "fast", PROFILE_DISABLED] {
                                                for elevated in [false, true] {
                                                    for output in [
                                                        WheelOutputMode::SmoothPulses,
                                                        WheelOutputMode::PreserveWholeNotches,
                                                    ] {
                                                        let process = if is_game {
                                                            "cs2.exe"
                                                        } else {
                                                            "chrome.exe"
                                                        };
                                                        let key = canonical_process_key(process);
                                                        let mut s = AppSettings::default();
                                                        s.enabled = enabled;
                                                        s.game_mode_enabled = game_mode;
                                                        s.auto_disable_windows_apps = auto_disable;
                                                        s.force_enable_all_apps = force_all;
                                                        s.wheel_output_mode = output;
                                                        s.profiles.push(profile("fast", "Fast"));
                                                        if excluded {
                                                            s.excluded_apps
                                                                .push(process.to_owned());
                                                        }
                                                        if !app_binding.is_empty() {
                                                            s.app_profiles.insert(
                                                                key.clone(),
                                                                app_binding.to_owned(),
                                                            );
                                                        }
                                                        if !monitor_case.is_empty() {
                                                            s.monitor_profiles.push(
                                                                monitor_binding(monitor_case),
                                                            );
                                                        }
                                                        if !app_monitor.is_empty() {
                                                            s.app_monitor_profiles.push(
                                                                AppMonitorProfile {
                                                                    process_name: key.clone(),
                                                                    device_name: "\\\\.\\DISPLAY1"
                                                                        .to_owned(),
                                                                    friendly_name: String::new(),
                                                                    profile_id: app_monitor
                                                                        .to_owned(),
                                                                    ..Default::default()
                                                                },
                                                            );
                                                        }
                                                        let app = AppTarget {
                                                            process_name: process.to_owned(),
                                                            monitor_device: "\\\\.\\DISPLAY1"
                                                                .to_owned(),
                                                            is_windows_app: windows_app,
                                                            is_elevated: elevated,
                                                            ..Default::default()
                                                        };
                                                        let input = RouteInput {
                                                            process_name: process,
                                                            monitor_device_name: "\\\\.\\DISPLAY1",
                                                            monitor_height_px: 1080.0,
                                                            device_key: None,
                                                            modifiers: Modifiers::default(),
                                                            axis: Axis::Vertical,
                                                            source: InputSource::Wheel,
                                                            delta: -120,
                                                            target_elevated: elevated,
                                                            target_windows_app: windows_app,
                                                            os_reduce_motion: false,
                                                            own_window: false,
                                                        };
                                                        let routed =
                                                            resolve_route(&s, &input).capture;
                                                        let tray = current_app_smoothing_active(
                                                            &s, &app, None,
                                                        );
                                                        assert_eq!(
                                                            tray, routed,
                                                            "enabled={enabled} game={is_game}/{game_mode} \
                                                             win={windows_app} auto={auto_disable} \
                                                             force={force_all} excl={excluded} \
                                                             app={app_binding:?} mon={monitor_case:?} \
                                                             app_mon={app_monitor:?} elev={elevated} \
                                                             out={output:?}"
                                                        );
                                                        checked += 1;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            checked >= 1000,
            "expected a broad routing matrix, only checked {checked} combinations"
        );
    }
}
