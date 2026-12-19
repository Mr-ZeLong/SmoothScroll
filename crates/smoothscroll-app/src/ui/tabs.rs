//! Settings window: sidebar navigation and all tabs. Rendered inside the
//! single root window owned by the on-demand UI thread.

use eframe::egui::{
    self, Align, Align2, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, Ui, Vec2,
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

pub use super::logic::{format_distance, format_duration, format_int};

// Per-tab rendering lives in child modules; the sidebar, shared tab shell and
// helpers stay here so `ui::tabs::*` paths are unchanged.
mod about;
mod advanced;
mod apps;
mod behavior;
mod devices;
mod game_mode;
mod scroll;
mod stats;

impl SmoothApp {
    pub(crate) fn sidebar_ui(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        ui.horizontal(|ui| {
            if let Some(tex) = &self.logo {
                ui.add(egui::Image::new((tex.id(), Vec2::new(34.0, 34.0))));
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
        for tab in [Tab::Scroll, Tab::Devices, Tab::Advanced] {
            if self.nav_item(ui, tab) {
                self.tab = tab;
            }
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(self.t("layout.nav_system").to_uppercase())
                .font(bold_font(10.0))
                .color(p.faint),
        );
        ui.add_space(4.0);
        for tab in [
            Tab::Apps,
            Tab::GameMode,
            Tab::Behavior,
            Tab::Stats,
            Tab::About,
        ] {
            if self.nav_item(ui, tab) {
                self.tab = tab;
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
            let (on, label) = if runtime.hook_ok {
                (true, self.t("native.hook_ok"))
            } else if runtime.hook_error.is_some() {
                (false, self.t("native.hook_error"))
            } else {
                (true, self.t("native.hook_ok"))
            };
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter()
                    .circle_filled(rect.center(), 3.5, if on { p.green } else { p.red });
                ui.label(RichText::new(label).font(regular_font(11.0)).color(p.muted));
            });
        });
    }

    fn nav_item(&mut self, ui: &mut Ui, tab: Tab) -> bool {
        let p = self.p;
        let active = self.tab == tab;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
        let hovered = resp.hovered();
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
        let label = self.t(&format!("tabs.{}.label", tab.id()));
        painter.text(
            egui::pos2(rect.left() + 16.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active {
                bold_font(13.0)
            } else {
                regular_font(13.0)
            },
            if active {
                p.text
            } else if hovered {
                p.text
            } else {
                p.muted
            },
        );
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        ui.add_space(2.0);
        resp.clicked()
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
                    RichText::new(self.t(&format!("tabs.{}.title", tab.id())))
                        .font(bold_font(24.0))
                        .color(p.text),
                );
                ui.add_space(-3.0);
                ui.label(
                    RichText::new(self.t(&format!("tabs.{}.description", tab.id())))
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
                Tab::Stats => self.tab_stats(ui),
                Tab::About => self.tab_about(ui),
            }
            ui.add_space(28.0);
        });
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
