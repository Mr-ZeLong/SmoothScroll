//! Settings window: sidebar navigation and all tabs. Rendered inside the
//! single root window owned by the on-demand UI thread.

use eframe::egui::{
    self, Align, Align2, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};
use smoothscroll_core::routing;
use smoothscroll_core::settings::{
    canonical_process_key, display_process_name, AppSettings, EasingMode, MotionMode,
    MotionOptions, Precision, QuickScrollModifier, RespectReduceMotion, ShiftWheelBehavior, Theme,
    WheelOutputMode, ALL_MONITORS, DEFAULT_STYLE_ACCELERATION_MAX, DEFAULT_STYLE_ANIMATION_MS,
    DEFAULT_STYLE_MAX_VELOCITY, DEFAULT_STYLE_STEP_PX, DEFAULT_STYLE_TAIL_RATIO, PROFILE_DISABLED,
};
use smoothscroll_platform as platform;
use std::time::{Duration, Instant};

use super::dialogs::{
    AbState, AssignState, ConfirmAction, ConfirmState, DemoScenario, ExcludedState,
    ProfileEditorState,
};
use super::theme::{bold_font, regular_font};
use super::widgets as w;
use super::{SmoothApp, ToastKind};
use crate::shared::Tab;

// Per-tab rendering lives in child modules; the sidebar, shared tab shell and
// helpers stay here so `ui::tabs::*` paths are unchanged.
mod about;
mod advanced;
mod apps;
mod behavior;
mod devices;
mod game_mode;
mod scroll;

impl SmoothApp {
    pub(crate) fn sidebar_ui(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        ui.horizontal(|ui| {
            if let Some(tex) = &self.logo {
                ui.add(
                    egui::Image::new((tex.id(), Vec2::new(34.0, 34.0))).alt_text("SmoothScroll"),
                );
            }
            ui.vertical(|ui| {
                ui.add_space(2.0);
                ui.label(
                    RichText::new("SmoothScroll")
                        .font(bold_font(17.0))
                        .color(p.text),
                );
                ui.add_space(-4.0);
                ui.label(
                    RichText::new(self.t("native.subtitle"))
                        .font(regular_font(10.5))
                        .color(p.muted),
                );
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            w::status_pill(
                ui,
                &p,
                settings.enabled,
                &self.t(if settings.enabled {
                    "tray.status_on"
                } else {
                    "tray.status_off"
                }),
            );
            let mode = settings.motion_mode();
            let mode_label = match mode {
                MotionMode::Legacy => self.t("motion_v3.mode_legacy"),
                MotionMode::Pulse => self.t("motion_v3.mode_pulse"),
                MotionMode::Physics => self.t("motion_v3.mode_physics"),
                MotionMode::Adaptive => self.t("motion_v3.mode_adaptive"),
            };
            w::pill(ui, &mode_label, p.accent, p.accent_soft);
        });
        ui.add_space(14.0);
        ui.label(
            RichText::new(self.t("layout.nav_primary").to_uppercase())
                .font(bold_font(10.0))
                .color(p.faint),
        );
        ui.add_space(4.0);
        let mut nav_items: Vec<(Tab, egui::Id)> = Vec::new();
        let mut focused_nav: Option<Tab> = None;
        let mut activate: Option<Tab> = None;
        ui.scope_builder(
            egui::UiBuilder::new()
                .accessibility_role(egui::Role::TabList)
                .accessibility_label(self.t("layout.nav_primary")),
            |ui| {
                for tab in [Tab::Scroll, Tab::Devices, Tab::Advanced] {
                    let (clicked, resp) = self.nav_item(ui, tab);
                    if clicked {
                        activate = Some(tab);
                    }
                    if resp.has_focus() {
                        focused_nav = Some(tab);
                    }
                    nav_items.push((tab, resp.id));
                }
            },
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(self.t("layout.nav_system").to_uppercase())
                .font(bold_font(10.0))
                .color(p.faint),
        );
        ui.add_space(4.0);
        ui.scope_builder(
            egui::UiBuilder::new()
                .accessibility_role(egui::Role::TabList)
                .accessibility_label(self.t("layout.nav_system")),
            |ui| {
                for tab in [Tab::Apps, Tab::GameMode, Tab::Behavior, Tab::About] {
                    let (clicked, resp) = self.nav_item(ui, tab);
                    if clicked {
                        activate = Some(tab);
                    }
                    if resp.has_focus() {
                        focused_nav = Some(tab);
                    }
                    nav_items.push((tab, resp.id));
                }
            },
        );
        if let Some(tab) = activate {
            self.tab = tab;
        }
        // Roving arrow-key focus for the sidebar tab list: Up/Down move to the
        // adjacent tab (wrapping), Home/End to the first/last; the active tab
        // follows the focus (automatic activation). Tab/Shift+Tab still walk
        // the nav items individually, and Space/Enter activate the focused one.
        if let Some(cur) = focused_nav {
            const NAV_ORDER: [Tab; 7] = [
                Tab::Scroll,
                Tab::Devices,
                Tab::Advanced,
                Tab::Apps,
                Tab::GameMode,
                Tab::Behavior,
                Tab::About,
            ];
            let (up, down, home, end) = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::Home),
                    i.key_pressed(Key::End),
                )
            });
            if up || down || home || end {
                let idx = NAV_ORDER.iter().position(|t| *t == cur).unwrap_or(0);
                let target = if home {
                    NAV_ORDER[0]
                } else if end {
                    NAV_ORDER[NAV_ORDER.len() - 1]
                } else {
                    let step = crate::ui::logic::roving_step(
                        idx,
                        NAV_ORDER.len(),
                        if up { -1 } else { 1 },
                        true,
                    )
                    .unwrap_or(idx);
                    NAV_ORDER[step]
                };
                if let Some((_, id)) = nav_items.iter().find(|(t, _)| *t == target) {
                    ui.ctx().memory_mut(|m| m.request_focus(*id));
                }
                if self.tab != target {
                    self.tab = target;
                }
                ui.ctx().request_repaint();
            }
        }
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            w::tiny(
                ui,
                &p,
                &format!(
                    "v{} · {}",
                    env!("CARGO_PKG_VERSION"),
                    self.t("native.native_build")
                ),
            );
            ui.add_space(2.0);
            w::pill(ui, &self.t("native.badge"), p.muted, p.card_soft);
            ui.add_space(4.0);
            let runtime = self.shared.lock().runtime.clone();
            // Mirror the About tab and tray panel: `(hook_ok=false,
            // hook_error=None)` is the pre-snapshot/default state (runtime
            // snapshot not yet applied), so show a neutral "unknown" row
            // instead of optimistically claiming the hook is active.
            let (dot, label) = if runtime.hook_ok {
                (p.green, self.t("native.hook_ok"))
            } else if runtime.hook_error.is_some() {
                (p.red, self.t("native.hook_error"))
            } else {
                (p.muted, self.t("native.hook_unknown"))
            };
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, dot);
                if let Some(err) = &runtime.hook_error {
                    ui.label(RichText::new(label).font(regular_font(11.0)).color(p.muted))
                        .on_hover_text(err);
                } else {
                    ui.label(RichText::new(label).font(regular_font(11.0)).color(p.muted));
                }
            });
        });
    }

    fn nav_item(&mut self, ui: &mut Ui, tab: Tab) -> (bool, egui::Response) {
        let p = self.p;
        let active = self.tab == tab;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
        let hovered = resp.hovered();
        let focused = resp.has_focus();
        let painter = ui.painter_at(rect);
        if active {
            painter.rect_filled(rect, CornerRadius::same(9), p.accent_soft);
            let bar = egui::Rect::from_min_size(
                egui::pos2(rect.left() + 1.0, rect.top() + 7.0),
                Vec2::new(3.0, rect.height() - 14.0),
            );
            painter.rect_filled(bar, CornerRadius::same(2), p.accent);
        } else if hovered {
            painter.rect_filled(rect, CornerRadius::same(9), p.hover);
        }
        if focused {
            // Visible keyboard-focus ring: `Sense::click()` already makes the
            // row reachable with Tab and activates it on Space/Enter.
            // Lock vertical arrows to this widget so egui's spatial focus
            // navigation does not fight the roving tab-list handler below.
            ui.ctx().memory_mut(|m| {
                m.set_focus_lock_filter(
                    resp.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            painter.rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(8),
                Stroke::new(1.5, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        let label = self.t_ref(tab_label_key(tab));
        // Screen readers get the role, selected state and localized tab name.
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, active, label));
        painter.text(
            egui::pos2(rect.left() + 16.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active {
                bold_font(13.0)
            } else {
                regular_font(13.0)
            },
            if active || hovered { p.text } else { p.muted },
        );
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        ui.add_space(2.0);
        (resp.clicked(), resp)
    }

    pub(crate) fn settings_content_ui(&mut self, ui: &mut Ui) {
        let p = self.p;
        let tab = self.tab;
        // Write-lock banner.
        let lock = self.shared.lock().write_lock.clone();
        if let Some(lock) = lock {
            Frame::new()
                .fill(p.red_soft)
                .stroke(Stroke::new(1.0, p.red.gamma_multiply(0.5)))
                .corner_radius(CornerRadius::same(11))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(self.t("native.write_locked"))
                                    .font(bold_font(13.0))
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
                            ui.label(RichText::new(body).font(regular_font(11.5)).color(p.text));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if w::secondary_button(ui, &p, &self.t("backup.title"), true) {
                                self.open_backup();
                            }
                        });
                    });
                });
            ui.add_space(10.0);
        }
        // Header.
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(self.t_ref(tab_title_key(tab)))
                        .font(bold_font(24.0))
                        .color(p.text),
                );
                ui.add_space(-3.0);
                ui.label(
                    RichText::new(self.t_ref(tab_description_key(tab)))
                        .font(regular_font(12.5))
                        .color(p.muted),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let settings = self.settings();
                w::status_pill(
                    ui,
                    &p,
                    settings.enabled,
                    &self.t(if settings.enabled {
                        "tray.status_on"
                    } else {
                        "tray.status_off"
                    }),
                );
            });
        });
        ui.add_space(8.0);
        w::hsep(ui, &p);
        ui.add_space(8.0);
        let mut area = ScrollArea::vertical()
            .id_salt(("settings_tab_scroll", tab.id()))
            .auto_shrink([false, false]);
        if let Some(off) = self.pending_scroll.take() {
            area = area.vertical_scroll_offset(off);
        }
        area.show(ui, |ui| {
            ui.set_width(ui.available_width());
            match tab {
                Tab::Scroll => self.tab_scroll(ui),
                Tab::Devices => self.tab_devices(ui),
                Tab::Advanced => self.tab_advanced(ui),
                Tab::Apps => self.tab_apps(ui),
                Tab::GameMode => self.tab_game_mode(ui),
                Tab::Behavior => self.tab_behavior(ui),
                Tab::About => self.tab_about(ui),
            }
            ui.add_space(28.0);
        });
    }
}

fn tab_label_key(tab: Tab) -> &'static str {
    match tab {
        Tab::Scroll => "tabs.scroll.label",
        Tab::Devices => "tabs.devices.label",
        Tab::Advanced => "tabs.advanced.label",
        Tab::Apps => "tabs.apps.label",
        Tab::GameMode => "tabs.gamemode.label",
        Tab::Behavior => "tabs.behavior.label",
        Tab::About => "tabs.about.label",
    }
}

fn tab_title_key(tab: Tab) -> &'static str {
    match tab {
        Tab::Scroll => "tabs.scroll.title",
        Tab::Devices => "tabs.devices.title",
        Tab::Advanced => "tabs.advanced.title",
        Tab::Apps => "tabs.apps.title",
        Tab::GameMode => "tabs.gamemode.title",
        Tab::Behavior => "tabs.behavior.title",
        Tab::About => "tabs.about.title",
    }
}

fn tab_description_key(tab: Tab) -> &'static str {
    match tab {
        Tab::Scroll => "tabs.scroll.description",
        Tab::Devices => "tabs.devices.description",
        Tab::Advanced => "tabs.advanced.description",
        Tab::Apps => "tabs.apps.description",
        Tab::GameMode => "tabs.gamemode.description",
        Tab::Behavior => "tabs.behavior.description",
        Tab::About => "tabs.about.description",
    }
}

fn mode_label(easing: &EasingMode, opts: &MotionOptions, i18n: &crate::i18n::I18n) -> String {
    let settings_mode = if opts.adaptive {
        MotionMode::Adaptive
    } else if opts.physics {
        MotionMode::Physics
    } else if *easing == EasingMode::Pulse {
        MotionMode::Pulse
    } else {
        MotionMode::Legacy
    };
    i18n.t(match settings_mode {
        MotionMode::Legacy => "motion_v3.mode_legacy",
        MotionMode::Pulse => "motion_v3.mode_pulse",
        MotionMode::Physics => "motion_v3.mode_physics",
        MotionMode::Adaptive => "motion_v3.mode_adaptive",
    })
}

/// Localized label for the profile that actually applies to `app` (or the
/// global default when no current app is known).
///
/// Mirrors `routing::profile_label`'s precedence (app+monitor > app >
/// monitor > global) but replaces the core's hard-coded English strings with
/// the existing localized `native.profile_default` /
/// `native.disabled_passthrough` keys or the real profile name (UI-6), so the
/// Runtime → Profile row no longer shows English `Default (global)` in every
/// language.
fn effective_profile_label(
    i18n: &crate::i18n::I18n,
    settings: &AppSettings,
    app: Option<&platform::AppTarget>,
) -> String {
    let choice = match app {
        Some(app) => {
            routing::resolve_profile_choice(settings, &app.process_name, &app.monitor_device)
        }
        None => routing::ProfileChoice::Global,
    };
    match choice {
        routing::ProfileChoice::Global => i18n.t("native.profile_default"),
        routing::ProfileChoice::Profile(profile) => profile.name.clone(),
        routing::ProfileChoice::Disabled | routing::ProfileChoice::MonitorDisabled => {
            i18n.t("native.disabled_passthrough")
        }
    }
}

fn upsert_device(
    s: &mut AppSettings,
    device_key: &str,
    name: &str,
    f: impl FnOnce(&mut smoothscroll_core::settings::DeviceProfile),
) {
    if let Some(existing) = s
        .device_profiles
        .iter_mut()
        .find(|d| d.device_key.eq_ignore_ascii_case(device_key))
    {
        f(existing);
        if existing.name.trim().is_empty() {
            existing.name = name.to_owned();
        }
    } else {
        let mut d = smoothscroll_core::settings::DeviceProfile {
            device_key: device_key.to_owned(),
            name: name.to_owned(),
            ..Default::default()
        };
        f(&mut d);
        s.device_profiles.push(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    /// Keys added for the UI/i18n P3 fixes (UI-16/17/19/23, I18N-5): every
    /// key must resolve in English and Chinese (no key fallthrough) and the
    /// placeholder-bearing ones must substitute, so no locale silently shows
    /// a raw key or a literal `{{...}}`.
    #[test]
    fn new_ui_keys_resolve_in_en_and_zh() {
        let en = I18n::new("en");
        let zh = I18n::new("zh");
        let plain = [
            "native.autostart_default_only",
            "native.settings_lock_busy",
            "native.export_live_target",
            "native.import_hint",
            "native.reduce_motion",
            "native.hook",
            "native.hook_unknown",
            "native.pacing",
            "native.hotkey_status_ok",
            "native.hotkey_status_off",
            "native.read_only_note",
            "native.preview_note",
            "native.hotkey_note_modifier",
            // UI-14 accessibility names/descriptions added for the remaining
            // TextEdit/ComboBox, painted-preview and onboarding surfaces.
            "native.a11y_search_games",
            "native.a11y_search_running",
            "native.a11y_filter_apps",
            "native.a11y_export_path",
            "native.a11y_import_path",
            "native.a11y_try_preview",
        ];
        for key in plain {
            for (locale, i18n) in [("en", &en), ("zh", &zh)] {
                let text = i18n.t(key);
                assert_ne!(text, key, "{locale}: {key} fell through to key");
                assert!(!text.trim().is_empty(), "{locale}: {key} empty");
            }
            assert_ne!(en.t(key), zh.t(key), "{key}: zh not translated");
        }
        // Placeholder-bearing keys used by the About footer and the profile
        // editor title (UI-16/UI-18).
        for (locale, i18n) in [("en", &en), ("zh", &zh)] {
            let footer = i18n.tf("native.footer", &[("version", "9.9.9")]);
            assert!(footer.contains("9.9.9"), "{locale}: {footer}");
            assert!(!footer.contains("{{"), "{locale}: {footer}");
            let title = i18n.tf("profiles.edit_title", &[("name", "Fast")]);
            assert!(title.contains("Fast"), "{locale}: {title}");
            assert!(!title.contains("{{"), "{locale}: {title}");
            let curve = i18n.tf(
                "native.a11y_curve_preview",
                &[("mode", "Quintic Out"), ("tail", "5.0")],
            );
            assert!(curve.contains("Quintic Out"), "{locale}: {curve}");
            assert!(curve.contains("5.0"), "{locale}: {curve}");
            assert!(!curve.contains("{{"), "{locale}: {curve}");
            let bar = i18n.tf(
                "native.a11y_ab_bar",
                &[
                    ("side", "A"),
                    ("value", "-24"),
                    ("t", "120"),
                    ("settle", "725"),
                ],
            );
            assert!(bar.contains("-24"), "{locale}: {bar}");
            assert!(bar.contains("725"), "{locale}: {bar}");
            assert!(!bar.contains("{{"), "{locale}: {bar}");
        }
        // The hotkey hint now includes Win: the recorder reads the physical
        // modifier state (`platform::current_modifier_state()`), which covers
        // the Win key that egui-winit does not report on Windows (UI-19).
        assert!(en.t("native.hotkey_note_modifier").contains("Win"));
        assert!(zh.t("native.hotkey_note_modifier").contains("Win"));
        // Localized status tokens (not hardcoded "OK"/"OFF" in en-only form).
        assert_eq!(en.t("native.hotkey_status_ok"), "OK");
        assert_eq!(zh.t("native.hotkey_status_ok"), "正常");
        assert_ne!(zh.t("native.hotkey_status_off"), "OFF");
        // Backup import hint is its own string, not a trimmed export message.
        assert!(en.t("native.import_hint").to_lowercase().contains("backup"));
        assert_ne!(
            en.t("native.import_hint"),
            en.t("native.export_ok").split("{{").next().unwrap().trim()
        );
    }

    /// UI-6: the Runtime → Profile row must be localized and reflect the
    /// profile that actually applies to the current app (app+monitor > app >
    /// monitor > global), never the core's hard-coded English
    /// `Default (global)` / `Disabled (pass-through)`.
    #[test]
    fn effective_profile_label_is_localized_and_follows_binding_precedence() {
        use smoothscroll_core::settings::{MonitorProfile, ScrollProfile, PROFILE_DISABLED};
        use smoothscroll_platform::AppTarget;

        let en = I18n::new("en");
        let zh = I18n::new("zh");
        let mut settings = AppSettings::default();
        let app = |proc: &str, monitor: &str| AppTarget {
            process_name: proc.to_owned(),
            monitor_device: monitor.to_owned(),
            ..Default::default()
        };
        let chrome = app("chrome.exe", "\\\\.\\DISPLAY1");
        let other = app("notepad.exe", "\\\\.\\DISPLAY1");
        let other_monitor = app("notepad.exe", "\\\\.\\DISPLAY2");

        // No current app and no bindings -> localized global default.
        assert_eq!(
            effective_profile_label(&zh, &settings, None),
            zh.t("native.profile_default")
        );
        assert_eq!(
            effective_profile_label(&zh, &settings, None),
            "默认（全局）"
        );
        assert_ne!(
            effective_profile_label(&zh, &settings, None),
            "Default (global)"
        );
        assert_eq!(
            effective_profile_label(&en, &settings, Some(&chrome)),
            en.t("native.profile_default")
        );
        assert_eq!(
            effective_profile_label(&en, &settings, Some(&chrome)),
            "Default (global)"
        );

        // App profile: the real profile name is shown.
        settings.profiles.push(ScrollProfile {
            id: "fast".to_owned(),
            name: "Fast".to_owned(),
            ..Default::default()
        });
        // `sanitize()` stores canonical process keys (lowercase, no `.exe`),
        // so the fixtures use the same canonical form.
        settings
            .app_profiles
            .insert("chrome".to_owned(), "fast".to_owned());
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&chrome)),
            "Fast"
        );

        // Monitor profile for another app (no app binding).
        settings.monitor_profiles.push(MonitorProfile {
            device_name: "\\\\.\\DISPLAY1".to_owned(),
            friendly_name: String::new(),
            profile_id: "fast".to_owned(),
            ..Default::default()
        });
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&other)),
            "Fast"
        );
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&other_monitor)),
            zh.t("native.profile_default")
        );

        // App binding set to Disabled -> localized pass-through text.
        settings
            .app_profiles
            .insert("chrome".to_owned(), PROFILE_DISABLED.to_owned());
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&chrome)),
            zh.t("native.disabled_passthrough")
        );
        assert_ne!(
            effective_profile_label(&zh, &settings, Some(&chrome)),
            "Disabled (pass-through)"
        );
        // App+monitor binding wins over the disabled app binding on that
        // monitor only.
        settings
            .app_monitor_profiles
            .push(smoothscroll_core::settings::AppMonitorProfile {
                process_name: "chrome".to_owned(),
                device_name: "\\\\.\\DISPLAY1".to_owned(),
                friendly_name: String::new(),
                profile_id: "fast".to_owned(),
                ..Default::default()
            });
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&chrome)),
            "Fast"
        );
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&app("chrome.exe", "\\\\.\\DISPLAY2"))),
            zh.t("native.disabled_passthrough")
        );

        // Monitor-only binding set to Disabled -> localized pass-through.
        settings.monitor_profiles[0].profile_id = PROFILE_DISABLED.to_owned();
        assert_eq!(
            effective_profile_label(&zh, &settings, Some(&other)),
            zh.t("native.disabled_passthrough")
        );
        assert_eq!(
            effective_profile_label(&en, &settings, Some(&other)),
            "Disabled (pass-through)"
        );
    }

    /// UI-8: the language picker matches the canonical locale the live
    /// dictionary renders for non-canonical / empty / unknown persisted tags.
    #[test]
    fn normalized_language_tags_are_picker_options() {
        for (tag, expected) in [
            ("zh-CN", "zh"),
            ("zh_CN", "zh"),
            ("zh", "zh"),
            ("en-US", "en"),
            ("EN", "en"),
            ("", "en"),
            ("xx", "en"),
            ("pt-br", "pt-BR"),
            ("pt-BR", "pt-BR"),
            ("de-DE", "de"),
        ] {
            let norm = crate::i18n::normalize_locale(tag);
            assert_eq!(norm, expected, "normalize_locale({tag:?})");
            assert!(
                crate::i18n::LOCALES.contains(&norm.as_str()),
                "{tag:?} -> {norm:?} is not a picker option"
            );
        }
    }
    #[test]
    fn tab_static_keys_resolve_for_all_tabs() {
        let en = I18n::new("en");
        for tab in [
            Tab::Scroll,
            Tab::Devices,
            Tab::Advanced,
            Tab::Apps,
            Tab::GameMode,
            Tab::Behavior,
            Tab::About,
        ] {
            for key in [
                tab_label_key(tab),
                tab_title_key(tab),
                tab_description_key(tab),
            ] {
                let text = en.t_ref(key);
                assert_ne!(text, key, "missing translation for {key}");
                assert!(!text.trim().is_empty(), "empty translation for {key}");
            }
        }
    }
}
