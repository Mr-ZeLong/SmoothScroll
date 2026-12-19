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

    // -----------------------------------------------------------------------
    // Scroll
    // -----------------------------------------------------------------------

    fn tab_scroll(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        // Hero / master switch.
        w::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("tray.smooth_scrolling"))
                            .font(bold_font(17.0))
                            .color(p.text),
                    );
                    ui.add_space(-2.0);
                    let text = if settings.enabled {
                        self.t("app.tagline_on")
                    } else {
                        self.t("app.tagline_off")
                    };
                    ui.label(RichText::new(text).font(regular_font(12.5)).color(p.muted));
                    if let Some(app) = self.shared.lock().current_app.clone() {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {}",
                                self.t("tray.current_app.heading"),
                                if app.display_name.trim().is_empty()
                                    || app.display_name.eq_ignore_ascii_case(&app.process_name)
                                {
                                    app.process_name.clone()
                                } else {
                                    format!("{} ({})", app.display_name, app.process_name)
                                }
                            ))
                            .font(regular_font(11.5))
                            .color(p.muted),
                        );
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(v) = w::toggle(ui, &p, settings.enabled, true) {
                        self.patch(|s| s.enabled = v);
                        if v {
                            self.push_toast(self.t("native.saved"), ToastKind::Ok);
                        }
                    }
                });
            });
        });
        ui.add_space(14.0);

        // Animation.
        w::section_label(ui, &p, &self.t("section.animation"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.easing_toggle.title"),
                Some(&self.t("settings.easing_toggle.desc")),
                settings.animation_easing,
                true,
            ) {
                self.patch(|s| s.animation_easing = v);
            }
            ui.add_space(6.0);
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
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("settings.easing_curve.title"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("settings.easing_curve.desc"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(v) = w::select(
                        ui,
                        &p,
                        "global_easing",
                        &settings.easing_mode,
                        &easing_opts,
                        200.0,
                        settings.animation_easing,
                    ) {
                        self.patch(|s| {
                            s.easing_mode = v;
                            if v == EasingMode::Pulse {
                                s.motion_options.physics = false;
                                s.motion_options.adaptive = false;
                            }
                        });
                    }
                });
            });
            ui.add_space(6.0);
            w::curve_preview(
                ui,
                &p,
                settings.easing_mode,
                settings.tail_to_head_ratio,
                settings.animation_easing,
                92.0,
            );
            w::tiny(ui, &p, &self.t("settings.easing_curve.preview"));
            if matches!(
                settings.motion_mode(),
                MotionMode::Physics | MotionMode::Adaptive
            ) {
                w::tiny(ui, &p, &self.t("settings.easing_curve.physics_note"));
            }
        });
        ui.add_space(14.0);
        w::section_label(ui, &p, &self.t("native.runtime"));
        w::card(ui, &p, |ui| {
            let runtime = self.shared.lock().runtime.clone();
            let v3 = settings.motion_mode() != MotionMode::Legacy && !settings.suspend_v3_motion;
            let rows = [
                (
                    self.t("native.engine_label"),
                    format!(
                        "{} · {}",
                        match settings.motion_mode() {
                            MotionMode::Legacy => self.t("motion_v3.mode_legacy"),
                            MotionMode::Pulse => self.t("motion_v3.mode_pulse"),
                            MotionMode::Physics => self.t("motion_v3.mode_physics"),
                            MotionMode::Adaptive => self.t("motion_v3.mode_adaptive"),
                        },
                        if v3 {
                            self.t("native.v3_on")
                        } else {
                            self.t("native.v3_off")
                        }
                    ),
                ),
                (
                    self.t("motion_v3.pacing"),
                    if runtime.compositor_active {
                        self.t("native.pacing_compositor")
                    } else {
                        self.t("native.pacing_timer")
                    },
                ),
                (
                    self.t("tray.current_app.profile"),
                    routing::profile_label(&settings, "", ""),
                ),
                (
                    self.t("native.tray_memory"),
                    self.t("native.no_webview_note"),
                ),
            ];
            for (i, (k, v)) in rows.iter().enumerate() {
                if i > 0 {
                    w::hsep(ui, &p);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).font(regular_font(12.5)).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(v).font(regular_font(12.5)).color(p.text));
                    });
                });
            }
        });
    }

    // -----------------------------------------------------------------------
    // Advanced
    // -----------------------------------------------------------------------

    fn tab_advanced(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();

        w::section_label(ui, &p, &self.t("section.advanced_scroll"));
        w::card(ui, &p, |ui| {
            let mut step = settings.step_size_px;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.step_size.title"),
                &self.t("settings.step_size.desc"),
                &mut step,
                10.0..=500.0,
                1.0,
                " px",
                0,
                DEFAULT_STYLE_STEP_PX,
                true,
            ) {
                self.patch(|s| s.step_size_px = step);
            }
            let mut anim = settings.animation_time_ms;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.anim_time.title"),
                &self.t("settings.anim_time.desc"),
                &mut anim,
                10.0..=2000.0,
                10.0,
                " ms",
                0,
                DEFAULT_STYLE_ANIMATION_MS,
                true,
            ) {
                self.patch(|s| s.animation_time_ms = anim);
            }
            let mut vel = settings.max_velocity;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.max_velocity.title"),
                &self.t("settings.max_velocity.desc"),
                &mut vel,
                5.0..=50.0,
                1.0,
                "",
                0,
                DEFAULT_STYLE_MAX_VELOCITY,
                true,
            ) {
                self.patch(|s| s.max_velocity = vel);
            }
            let mut accel = settings.acceleration_max;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.accel_max.title"),
                &self.t("settings.accel_max.desc"),
                &mut accel,
                1.0..=20.0,
                0.5,
                "×",
                1,
                DEFAULT_STYLE_ACCELERATION_MAX,
                true,
            ) {
                self.patch(|s| s.acceleration_max = accel);
            }
            let mut tail = settings.tail_to_head_ratio;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.tail_ratio.title"),
                &self.t("settings.tail_ratio.desc"),
                &mut tail,
                1.0..=8.0,
                0.1,
                "",
                1,
                DEFAULT_STYLE_TAIL_RATIO,
                true,
            ) {
                self.patch(|s| s.tail_to_head_ratio = tail);
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("section.direction"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.reverse_wheel.title"),
                Some(&self.t("settings.reverse_wheel.desc")),
                settings.reverse_wheel_direction,
                true,
            ) {
                self.patch(|s| s.reverse_wheel_direction = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.horizontal_smoothness.title"),
                Some(&self.t("settings.horizontal_smoothness.desc")),
                settings.horizontal_smoothness,
                true,
            ) {
                self.patch(|s| s.horizontal_smoothness = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.horizontal_invert.title"),
                Some(&self.t("settings.horizontal_invert.desc")),
                settings.horizontal_invert,
                true,
            ) {
                self.patch(|s| s.horizontal_invert = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("settings.shift_wheel_conversion.title"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("settings.shift_wheel_conversion.desc"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let opts = [
                        (
                            ShiftWheelBehavior::Preserve,
                            self.t("settings.shift_wheel_conversion.title"),
                        ),
                        (
                            ShiftWheelBehavior::ConvertToHorizontal,
                            self.t("native.vertical_to_horizontal"),
                        ),
                    ];
                    if let Some(v) = w::select(
                        ui,
                        &p,
                        "shift_behavior",
                        &settings.shift_wheel_behavior,
                        &opts,
                        210.0,
                        true,
                    ) {
                        self.patch(|s| s.shift_wheel_behavior = v);
                    }
                });
            });
            ui.add_space(6.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.smooth_zoom.title"),
                Some(&self.t("settings.smooth_zoom.desc")),
                settings.smooth_zoom,
                true,
            ) {
                self.patch(|s| s.smooth_zoom = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.zoom_invert.title"),
                Some(&self.t("settings.zoom_invert.desc")),
                settings.zoom_invert,
                true,
            ) {
                self.patch(|s| s.zoom_invert = v);
            }
            let mut zs = settings.zoom_sensitivity;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.zoom_sensitivity.title"),
                &self.t("settings.zoom_sensitivity.desc"),
                &mut zs,
                0.25..=3.0,
                0.05,
                "×",
                2,
                1.0,
                true,
            ) {
                self.patch(|s| s.zoom_sensitivity = zs);
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("settings.wheel_output_mode.title"));
        w::card(ui, &p, |ui| {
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
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("settings.wheel_output_mode.title"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("settings.wheel_output_mode.desc"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(v) = w::select(
                        ui,
                        &p,
                        "wheel_output_mode",
                        &settings.wheel_output_mode,
                        &out_opts,
                        200.0,
                        true,
                    ) {
                        self.patch(|s| s.wheel_output_mode = v);
                    }
                });
            });
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.screen_span_scale.title"),
                Some(&self.t("settings.screen_span_scale.desc")),
                settings.screen_span_scale,
                true,
            ) {
                self.patch(|s| s.screen_span_scale = v);
            }
            let cap_on = settings.max_speed_px_s.is_some();
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.max_speed_cap.title"),
                Some(&self.t("settings.max_speed_cap.desc")),
                cap_on,
                true,
            ) {
                self.patch(|s| s.max_speed_px_s = if v { Some(4000.0) } else { None });
            }
            if let Some(mut cap) = settings.max_speed_px_s {
                if w::slider_row(
                    ui,
                    &p,
                    &self.t("settings.max_speed_cap.title"),
                    &self.t("settings.max_speed_cap.unlimited"),
                    &mut cap,
                    600.0..=20000.0,
                    100.0,
                    " px/s",
                    0,
                    4000.0,
                    true,
                ) {
                    self.patch(|s| s.max_speed_px_s = Some(cap));
                }
            }
            let mut knee = settings.high_res_soft_knee_boost;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.high_res_soft_knee.title"),
                &self.t("settings.high_res_soft_knee.desc"),
                &mut knee,
                0.0..=4.0,
                0.1,
                "",
                2,
                0.0,
                true,
            ) {
                self.patch(|s| s.high_res_soft_knee_boost = knee);
            }
            let mut grace = settings.high_res_grab_grace_ms;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.high_res_grab_grace.title"),
                &self.t("settings.high_res_grab_grace.desc"),
                &mut grace,
                0.0..=1000.0,
                25.0,
                " ms",
                0,
                0.0,
                true,
            ) {
                self.patch(|s| s.high_res_grab_grace_ms = grace);
            }
        });
        ui.add_space(16.0);

        // --- Engine V3 -----------------------------------------------------
        self.v3_card(ui);
        ui.add_space(12.0);
        self.ab_card(ui, &settings);
    }

    fn v3_card(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let runtime = self.shared.lock().runtime.clone();
        w::card(ui, &p, |ui| {
            ui.label(
                RichText::new(self.t("native.engine_v3_native"))
                    .font(bold_font(16.5))
                    .color(p.text),
            );
            ui.label(
                RichText::new(self.t("native.engine_section_desc"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            ui.add_space(4.0);
            w::pill(
                ui,
                &if settings.suspend_v3_motion {
                    self.t("native.suspend")
                } else {
                    self.t("native.v3_on")
                },
                if settings.suspend_v3_motion {
                    p.amber
                } else {
                    p.green
                },
                if settings.suspend_v3_motion {
                    p.red_soft
                } else {
                    p.green_soft
                },
            );
            ui.add_space(6.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("motion_v3.suspend"),
                Some(&self.t("motion_v3.suspend_desc")),
                settings.suspend_v3_motion,
                true,
            ) {
                self.patch(|s| s.suspend_v3_motion = v);
            }
            if settings.suspend_v3_motion {
                w::tiny(ui, &p, &self.t("motion_v3.suspend_active"));
            }
            ui.add_space(6.0);
            w::hsep(ui, &p);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("motion_v3.mode"))
                        .font(regular_font(13.5))
                        .color(p.text),
                );
                ui.label(
                    RichText::new(self.t("motion_v3.mode_desc"))
                        .font(regular_font(11.5))
                        .color(p.muted),
                );
            });
            ui.add_space(4.0);
            let current_mode = settings.motion_mode();
            let modes = [
                (
                    MotionMode::Legacy,
                    self.t("motion_v3.mode_legacy"),
                    self.t("motion_v3.legacy_desc"),
                ),
                (
                    MotionMode::Pulse,
                    self.t("motion_v3.mode_pulse"),
                    self.t("motion_v3.pulse_desc"),
                ),
                (
                    MotionMode::Physics,
                    self.t("motion_v3.mode_physics"),
                    self.t("settings.easing_curve.PhysicsDescription"),
                ),
                (
                    MotionMode::Adaptive,
                    self.t("motion_v3.mode_adaptive"),
                    self.t("settings.easing_curve.AdaptiveDescription"),
                ),
            ];
            let mut chosen: Option<MotionMode> = None;
            let gap = 8.0;
            let cols = 4usize;
            let card_w =
                ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(110.0);
            egui::Grid::new("v3_modes")
                .num_columns(cols)
                .spacing([gap, gap])
                .show(ui, |ui| {
                    for (i, (mode, name, desc)) in modes.iter().enumerate() {
                        let selected = current_mode == *mode;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(card_w, 78.0), Sense::click());
                        let hovered = resp.hovered();
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(
                            rect,
                            CornerRadius::same(10),
                            if selected {
                                p.accent_soft
                            } else if hovered {
                                p.hover
                            } else {
                                p.input
                            },
                        );
                        painter.rect_stroke(
                            rect,
                            CornerRadius::same(10),
                            Stroke::new(
                                if selected { 1.5 } else { 1.0 },
                                if selected { p.accent } else { p.border },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        painter.text(
                            egui::pos2(rect.left() + 10.0, rect.top() + 15.0),
                            Align2::LEFT_CENTER,
                            name,
                            bold_font(12.5),
                            if selected { p.accent } else { p.text },
                        );
                        let g =
                            painter.layout(desc.clone(), regular_font(9.8), p.muted, card_w - 20.0);
                        painter.galley(
                            egui::pos2(rect.left() + 10.0, rect.top() + 28.0),
                            g,
                            p.muted,
                        );
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            chosen = Some(*mode);
                        }
                        if i % cols == cols - 1 {
                            ui.end_row();
                        }
                    }
                });
            if let Some(mode) = chosen {
                self.patch(|s| match mode {
                    MotionMode::Legacy => {
                        s.motion_options.physics = false;
                        s.motion_options.adaptive = false;
                        // Output precision is independent of the easing engine:
                        // keep the user's current Fine/Legacy/V3 choice (the
                        // built-in default is Legacy easing + Fine output).
                        if s.easing_mode == EasingMode::Pulse {
                            s.easing_mode = EasingMode::QuinticOut;
                        }
                    }
                    MotionMode::Pulse => {
                        s.motion_options.physics = false;
                        s.motion_options.adaptive = false;
                        s.easing_mode = EasingMode::Pulse;
                        s.animation_easing = true;
                    }
                    MotionMode::Physics => {
                        s.motion_options.physics = true;
                        s.motion_options.adaptive = false;
                    }
                    MotionMode::Adaptive => {
                        s.motion_options.adaptive = true;
                        s.motion_options.physics = false;
                    }
                });
            }
            ui.add_space(8.0);
            w::hsep(ui, &p);
            ui.add_space(6.0);
            ui.label(
                RichText::new(self.t("motion_v3.precision"))
                    .font(regular_font(13.5))
                    .color(p.text),
            );
            ui.label(
                RichText::new(self.t("motion_v3.precision_desc"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            ui.add_space(3.0);
            {
                let precs = [Precision::Legacy, Precision::Unit, Precision::Twelve];
                let labels = [
                    self.t("motion_v3.precision_legacy"),
                    self.t("motion_v3.precision_fine"),
                    self.t("motion_v3.precision_explicit"),
                ];
                let sel = precs
                    .iter()
                    .position(|x| *x == settings.motion_options.precision)
                    .unwrap_or(0);
                let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                if let Some(i) = w::segmented(ui, &p, &label_refs, sel, true) {
                    self.patch(|s| s.motion_options.precision = precs[i]);
                }
            }
            ui.add_space(6.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("motion_v3.reversal"),
                Some(&self.t("motion_v3.reversal_desc")),
                settings.motion_options.cancel_on_reversal,
                true,
            ) {
                self.patch(|s| s.motion_options.cancel_on_reversal = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("motion_v3.cadence"),
                Some(&self.t("motion_v3.cadence_desc")),
                settings.motion_options.detent_cadence,
                true,
            ) {
                self.patch(|s| s.motion_options.detent_cadence = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.easing_curve.Flick"),
                Some(&self.t("settings.easing_curve.FlickDescription")),
                settings.motion_options.flick_momentum,
                true,
            ) {
                self.patch(|s| s.motion_options.flick_momentum = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("motion_v3.pacing"),
                Some(&self.t("motion_v3.pacing_desc")),
                settings.compositor_pacing,
                true,
            ) {
                self.patch(|s| s.compositor_pacing = v);
            }
            ui.horizontal(|ui| {
                w::muted(ui, &p, &format!("{}:", self.t("motion_v3.pacing_worker")));
                w::pill(
                    ui,
                    &format!(
                        "{} · {}",
                        if runtime.compositor_active {
                            self.t("native.pacing_compositor")
                        } else {
                            self.t("native.pacing_timer")
                        },
                        runtime.pacer_label
                    ),
                    if runtime.compositor_active {
                        p.green
                    } else {
                        p.muted
                    },
                    if runtime.compositor_active {
                        p.green_soft
                    } else {
                        p.card_soft
                    },
                );
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, &self.t("native.reset_v3"), true) {
                    self.patch(|s| {
                        // Match the built-in default feel: Fine output, no
                        // Adaptive/flick/cadence, Physics on, compositor pacing on.
                        s.motion_options = MotionOptions {
                            precision: Precision::Unit,
                            physics: true,
                            ..MotionOptions::default()
                        };
                        s.suspend_v3_motion = false;
                        s.compositor_pacing = true;
                        s.easing_mode = EasingMode::QuinticOut;
                        s.animation_easing = true;
                    });
                    self.push_toast(self.t("native.saved"), ToastKind::Ok);
                }
                ui.label(
                    RichText::new(self.t("motion_v3.description"))
                        .font(regular_font(11.0))
                        .color(p.muted),
                );
            });
        });
    }

    fn ab_card(&mut self, ui: &mut Ui, settings: &AppSettings) {
        let p = self.p;
        w::card(ui, &p, |ui| {
            ui.label(
                RichText::new(self.t("motion_v3.compare"))
                    .font(bold_font(15.0))
                    .color(p.text),
            );
            ui.label(
                RichText::new(self.t("motion_v3.compare_desc"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            ui.add_space(6.0);
            // Scenario selector + advanced toggle.
            let scenarios = DemoScenario::ALL;
            let labels: Vec<String> = scenarios
                .iter()
                .map(|s| self.t(&format!("motion_v3.{}", s.key())))
                .collect();
            let sel = scenarios
                .iter()
                .position(|s| *s == self.ab.scenario)
                .unwrap_or(1);
            let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
            ui.label(
                RichText::new(self.t("motion_v3.scenario"))
                    .font(regular_font(12.5))
                    .color(p.muted),
            );
            ui.add_space(2.0);
            if let Some(i) = w::segmented(ui, &p, &label_refs, sel, true) {
                self.ab.scenario = scenarios[i];
                self.ab.reset();
            }
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("motion_v3.include_advanced"),
                None,
                self.ab.include_advanced,
                true,
            ) {
                self.ab.include_advanced = v;
                self.ab.reset();
            }
            self.ab.sync(settings);
            // Playback controls.
            let (playhead, playing) = self.ab.playhead();
            if playing {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
            ui.add_space(4.0);
            let a = self.ab.a.clone().unwrap_or_default();
            let b = self.ab.b.clone().unwrap_or_default();
            let max_abs = a.total.abs().max(b.total.abs()).max(1.0);
            let bar_w = (ui.available_width() - 150.0).max(120.0);
            for (label, sim, color_soft, color) in [
                (self.t("motion_v3.side_a"), &a, p.card_soft, p.muted),
                (self.t("motion_v3.side_b"), &b, p.accent_soft, p.accent),
            ] {
                let value = AbState::value_at(sim, playhead);
                let frac = (value.abs() / max_abs).clamp(0.0, 1.0) as f32;
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.text(
                    egui::pos2(rect.left(), rect.top() + 10.0),
                    Align2::LEFT_CENTER,
                    label.clone(),
                    bold_font(11.5),
                    p.muted,
                );
                let track = egui::Rect::from_min_size(
                    egui::pos2(rect.left() + 110.0, rect.top() + 4.0),
                    Vec2::new(bar_w, 13.0),
                );
                painter.rect_filled(track, CornerRadius::same(7), p.input);
                let fill = egui::Rect::from_min_size(
                    track.min,
                    Vec2::new((track.width() * frac).max(4.0), track.height()),
                );
                painter.rect_filled(
                    fill,
                    CornerRadius::same(7),
                    if color == p.muted { p.muted } else { p.accent },
                );
                painter.circle_filled(
                    egui::pos2(track.left() + track.width() * frac, track.center().y),
                    6.0,
                    if color == p.muted { p.muted } else { p.accent },
                );
                let _ = color_soft;
                // Settle marker at the bar's end.
                painter.text(
                    egui::pos2(rect.right() - 2.0, rect.top() + 10.0),
                    Align2::RIGHT_CENTER,
                    format!("{:.0} ms", sim.settle_ms),
                    regular_font(10.5),
                    p.muted,
                );
            }
            ui.add_space(4.0);
            // Stats grid: one label row per side, with four aligned cells.
            let cols = 4usize;
            let gap = 10.0;
            let cell_w =
                ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(70.0);
            for (side, sim) in [("A", &a), ("B", &b)] {
                let first = sim
                    .first_output
                    .map(|v| format!("{v}"))
                    .unwrap_or_else(|| "—".to_owned());
                let cells = [
                    (self.t("motion_v3.first_output"), first),
                    (
                        self.t("motion_v3.settle"),
                        format!("{:.0} ms", sim.settle_ms),
                    ),
                    (self.t("motion_v3.net_units"), format!("{:.0}", sim.total)),
                    (self.t("motion_v3.output_rows"), format!("{}", sim.n_rows)),
                ];
                ui.horizontal(|ui| {
                    let side_color = if side == "B" { p.accent } else { p.muted };
                    let side_bg = if side == "B" {
                        p.accent_soft
                    } else {
                        p.card_soft
                    };
                    w::pill(
                        ui,
                        &self.t(if side == "B" {
                            "motion_v3.side_b"
                        } else {
                            "motion_v3.side_a"
                        }),
                        side_color,
                        side_bg,
                    );
                });
                ui.add_space(2.0);
                egui::Grid::new(if side == "A" {
                    "ab_stats_a"
                } else {
                    "ab_stats_b"
                })
                .num_columns(cols)
                .spacing([gap, 2.0])
                .show(ui, |ui| {
                    for (k, _) in &cells {
                        ui.allocate_ui_with_layout(
                            Vec2::new(cell_w, 16.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.label(RichText::new(k).font(regular_font(9.8)).color(p.faint));
                            },
                        );
                    }
                    ui.end_row();
                    for (_, v) in &cells {
                        ui.allocate_ui_with_layout(
                            Vec2::new(cell_w, 22.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.label(RichText::new(v).font(bold_font(13.0)).color(p.text));
                            },
                        );
                    }
                    ui.end_row();
                });
                ui.add_space(6.0);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if w::primary_button(ui, &p, &self.t("motion_v3.play"), true) {
                    self.ab.play();
                }
                if w::secondary_button(ui, &p, &self.t("motion_v3.reset_preview"), true) {
                    self.ab.reset();
                }
            });
        });
    }

    // -----------------------------------------------------------------------
    // Devices
    // -----------------------------------------------------------------------

    fn tab_devices(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        if self
            .devices_loaded_at
            .is_none_or(|t| t.elapsed() > Duration::from_secs(10))
        {
            self.devices = platform::list_input_devices();
            self.devices_loaded_at = Some(Instant::now());
        }
        w::section_label(ui, &p, &self.t("section.touchpad"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.touchpad.enable.title"),
                Some(&self.t("settings.touchpad.enable.desc")),
                settings.touchpad_smoothing_enabled,
                true,
            ) {
                self.patch(|s| s.touchpad_smoothing_enabled = v);
            }
            let mut mult = settings.touchpad_pixel_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.touchpad.pixel_multiplier.title"),
                &self.t("settings.touchpad.pixel_multiplier.desc"),
                &mut mult,
                0.25..=3.0,
                0.05,
                "×",
                2,
                1.0,
                settings.touchpad_smoothing_enabled,
            ) {
                self.patch(|s| s.touchpad_pixel_multiplier = mult);
            }
            let mut acc = settings.touchpad_acceleration_factor;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.touchpad.acceleration.title"),
                &self.t("settings.touchpad.acceleration.desc"),
                &mut acc,
                0.0..=2.0,
                0.05,
                "",
                2,
                0.0,
                settings.touchpad_smoothing_enabled,
            ) {
                self.patch(|s| s.touchpad_acceleration_factor = acc);
            }
        });
        ui.add_space(10.0);
        w::section_label(ui, &p, &self.t("section.device_profiles"));
        w::muted(ui, &p, &self.t("device_profiles.description"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if w::link_button(ui, &p, &format!("↻ {}", self.t("device_profiles.refresh"))) {
                self.devices = platform::list_input_devices();
                self.devices_loaded_at = Some(Instant::now());
            }
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    self.t("native.detected_source"),
                    self.devices.len()
                ))
                .font(regular_font(11.5))
                .color(p.muted),
            );
        });
        ui.add_space(6.0);
        if self.devices.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, &self.t("device_profiles.empty"));
            });
            return;
        }
        let devices = self.devices.clone();
        for dev in &devices {
            let lookup_key = dev.id.clone();
            let existing = settings
                .device_profiles
                .iter()
                .find(|d| d.device_key.eq_ignore_ascii_case(&lookup_key))
                .cloned();
            let is_touchpad = dev.name.to_ascii_lowercase().contains("touchpad")
                || dev.name.to_ascii_lowercase().contains("precision");
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&dev.name).font(bold_font(13.5)).color(p.text));
                    w::pill(ui, &dev.transport, p.muted, p.card_soft);
                    if is_touchpad {
                        w::pill(
                            ui,
                            &self.t("settings.touchpad.source.Touchpad"),
                            p.accent,
                            p.accent_soft,
                        );
                    } else {
                        w::pill(
                            ui,
                            &self.t("settings.touchpad.source.Wheel"),
                            p.muted,
                            p.card_soft,
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(ov) = &existing {
                            if w::link_button(
                                ui,
                                &p,
                                &self
                                    .t("device_profiles.remove_aria")
                                    .replace("{{name}}", &dev.name),
                            ) {
                                self.patch(|s| {
                                    s.device_profiles
                                        .retain(|d| !d.device_key.eq_ignore_ascii_case(&lookup_key))
                                });
                            }
                            let _ = ov;
                        }
                    });
                });
                w::tiny(ui, &p, &dev.id);
                ui.add_space(4.0);
                let cur_mode = match existing.as_ref().and_then(|d| d.enabled) {
                    None => 0usize,
                    Some(true) => 1,
                    Some(false) => 2,
                };
                let mode_labels = [
                    self.t("device_profiles.mode_default"),
                    self.t("device_profiles.mode_enabled"),
                    self.t("device_profiles.mode_disabled"),
                ];
                let refs: Vec<&str> = mode_labels.iter().map(|s| s.as_str()).collect();
                if let Some(i) = w::segmented(ui, &p, &refs, cur_mode, true) {
                    let enabled = match i {
                        0 => None,
                        1 => Some(true),
                        _ => Some(false),
                    };
                    self.patch(|s| {
                        upsert_device(s, &lookup_key, &dev.name, |d| d.enabled = enabled)
                    });
                }
                let ov_enabled =
                    existing.is_some() && existing.as_ref().and_then(|d| d.enabled) != Some(false);
                if existing.is_some() {
                    ui.add_space(4.0);
                    let mut step = existing
                        .as_ref()
                        .and_then(|d| d.step_size_px)
                        .unwrap_or(settings.step_size_px);
                    let step_custom = existing.as_ref().and_then(|d| d.step_size_px).is_some();
                    let _ = step_custom;
                    if w::slider_row(
                        ui,
                        &p,
                        &self.t("device_profiles.step_size"),
                        &self.t("device_profiles.inherit"),
                        &mut step,
                        10.0..=500.0,
                        1.0,
                        " px",
                        0,
                        settings.step_size_px,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.step_size_px = Some(step)
                            })
                        });
                    }
                    let mut speed = existing
                        .as_ref()
                        .and_then(|d| d.speed_multiplier)
                        .unwrap_or(1.0);
                    if w::slider_row(
                        ui,
                        &p,
                        &self.t("device_profiles.speed_mult"),
                        &self.t("device_profiles.inherit"),
                        &mut speed,
                        0.25..=3.0,
                        0.05,
                        "×",
                        2,
                        1.0,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.speed_multiplier = Some(speed)
                            })
                        });
                    }
                    let rev = existing
                        .as_ref()
                        .and_then(|d| d.reverse_wheel_direction)
                        .unwrap_or(false);
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        &self.t("device_profiles.reverse_dir"),
                        None,
                        rev,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.reverse_wheel_direction = Some(v)
                            })
                        });
                    }
                }
            });
            ui.add_space(8.0);
        }
    }

    // -----------------------------------------------------------------------
    // Apps
    // -----------------------------------------------------------------------

    fn tab_apps(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();

        w::section_label(ui, &p, &self.t("section.profiles"));
        w::muted(ui, &p, &self.t("profiles.description"));
        ui.add_space(6.0);
        if settings.profiles.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, &self.t("profiles.empty"));
            });
        } else {
            for profile in settings.profiles.clone() {
                let assigned_apps = settings
                    .app_profiles
                    .values()
                    .filter(|v| **v == profile.id)
                    .count()
                    + settings
                        .app_monitor_profiles
                        .iter()
                        .filter(|b| b.profile_id == profile.id)
                        .count()
                    + settings
                        .monitor_profiles
                        .iter()
                        .filter(|m| m.profile_id == profile.id)
                        .count();
                w::card(ui, &p, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&profile.name)
                                    .font(bold_font(14.0))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} px · {} ms · v{} · a{} · {}",
                                    profile.step_size_px as i32,
                                    profile.animation_time_ms as i32,
                                    profile.max_velocity as i32,
                                    profile.acceleration_max as i32,
                                    mode_label(
                                        &profile.easing_mode,
                                        &profile.motion_options,
                                        &self.i18n
                                    )
                                ))
                                .font(regular_font(11.0))
                                .color(p.muted),
                            );
                            if assigned_apps > 0 {
                                w::pill(
                                    ui,
                                    &self.tf(
                                        "profiles.assigned_to_plural",
                                        &[("count", &assigned_apps.to_string())],
                                    ),
                                    p.accent,
                                    p.accent_soft,
                                );
                            } else {
                                w::tiny(ui, &p, &self.t("profiles.unassigned"));
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if w::danger_button(ui, &p, &self.t("native.remove"), true) {
                                let in_use =
                                    settings.app_profiles.values().any(|v| v == &profile.id)
                                        || settings
                                            .app_monitor_profiles
                                            .iter()
                                            .any(|b| b.profile_id == profile.id)
                                        || settings
                                            .monitor_profiles
                                            .iter()
                                            .any(|m| m.profile_id == profile.id);
                                if in_use {
                                    let msg = self
                                        .t("errors.profile_in_use")
                                        .replace("{{count}}", &assigned_apps.to_string());
                                    self.push_toast(msg, ToastKind::Error);
                                } else {
                                    self.confirm = Some(ConfirmState {
                                        title: self
                                            .t("profiles.delete_confirm")
                                            .replace("{{name}}", &profile.name),
                                        body: self.t("profiles.delete_confirm_desc"),
                                        confirm_label: self.t("profiles.delete"),
                                        danger: true,
                                        action: ConfirmAction::DeleteProfile(profile.id.clone()),
                                    });
                                }
                            }
                            if w::secondary_button(ui, &p, &self.t("native.edit"), true) {
                                self.profile_editor = Some(ProfileEditorState::new(
                                    &settings,
                                    profile.id.clone(),
                                    Some(&profile),
                                ));
                            }
                        });
                    });
                });
                ui.add_space(8.0);
            }
        }
        ui.add_space(2.0);
        if w::primary_button(ui, &p, &format!("+ {}", self.t("profiles.create")), true) {
            self.new_profile_seq = self.new_profile_seq.wrapping_add(1);
            let id = format!(
                "profile-{}-{}",
                SmoothApp::now_unix_ms(),
                self.new_profile_seq
            );
            self.profile_editor = Some(ProfileEditorState::new(&settings, id, None));
        }
        ui.add_space(14.0);

        // Monitor profiles.
        w::section_label(ui, &p, &self.t("section.monitor_profiles"));
        w::muted(ui, &p, &self.t("monitor_profiles.description"));
        ui.add_space(6.0);
        let monitors = platform::list_monitors();
        let mon_list: Vec<(String, String)> = monitors
            .iter()
            .map(|m| {
                (
                    m.device_name.clone(),
                    if m.friendly_name.trim().is_empty() {
                        m.device_name.clone()
                    } else {
                        m.friendly_name.clone()
                    },
                )
            })
            .collect();
        if mon_list.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, &self.t("native.no_devices"));
            });
        }
        for (device, friendly) in &mon_list {
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(friendly).font(bold_font(13.0)).color(p.text));
                        w::tiny(ui, &p, device);
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current = settings
                            .monitor_profiles
                            .iter()
                            .find(|m| m.device_name.eq_ignore_ascii_case(device))
                            .map(|m| m.profile_id.clone())
                            .unwrap_or_default();
                        let mut opts: Vec<(String, String)> =
                            vec![(String::new(), self.t("monitor_profiles.global_default"))];
                        for prof in &settings.profiles {
                            opts.push((prof.id.clone(), prof.name.clone()));
                        }
                        if let Some(sel) = w::select(
                            ui,
                            &p,
                            &format!("monitor_{device}"),
                            &current,
                            &opts,
                            200.0,
                            true,
                        ) {
                            self.patch(|s| {
                                s.monitor_profiles
                                    .retain(|m| !m.device_name.eq_ignore_ascii_case(device));
                                if !sel.is_empty() {
                                    s.monitor_profiles.push(
                                        smoothscroll_core::settings::MonitorProfile {
                                            device_name: device.clone(),
                                            friendly_name: friendly.clone(),
                                            profile_id: sel,
                                        },
                                    );
                                }
                            });
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        ui.add_space(10.0);

        // Per-app assignments.
        w::section_label(ui, &p, &self.t("section.app_profiles"));
        w::muted(ui, &p, &self.t("app_profiles.description"));
        ui.add_space(6.0);
        let mut bindings: Vec<(String, String, String)> = Vec::new();
        for (proc, pid) in &settings.app_profiles {
            bindings.push((proc.clone(), String::new(), pid.clone()));
        }
        for b in &settings.app_monitor_profiles {
            bindings.push((
                b.process_name.clone(),
                b.device_name.clone(),
                b.profile_id.clone(),
            ));
        }
        if bindings.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, &self.t("app_profiles.empty"));
            });
        }
        for (proc, monitor, pid) in bindings {
            let profile_name = if pid == PROFILE_DISABLED {
                self.t("tray.profile_disabled")
            } else {
                settings
                    .profiles
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| self.t("app_profiles.unknown_profile"))
            };
            let mon_label = if monitor.is_empty() {
                self.t("native.all_monitors")
            } else {
                settings
                    .monitor_profiles
                    .iter()
                    .find(|m| m.device_name.eq_ignore_ascii_case(&monitor))
                    .map(|m| m.friendly_name.clone())
                    .unwrap_or_else(|| monitor.clone())
            };
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(display_process_name(&proc))
                                .font(bold_font(13.0))
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!("{} · {}", mon_label, profile_name))
                                .font(regular_font(11.5))
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::danger_button(ui, &p, &self.t("native.remove"), true) {
                            self.patch(|s| {
                                if monitor.is_empty() {
                                    s.remove_app_profile(&proc);
                                } else {
                                    s.remove_app_monitor_profile(&proc, &monitor);
                                }
                            });
                        }
                        if w::secondary_button(ui, &p, &self.t("native.edit"), true) {
                            self.assign = Some(AssignState::new(
                                &settings,
                                None,
                                Some((
                                    proc.clone(),
                                    if monitor.is_empty() {
                                        ALL_MONITORS.to_owned()
                                    } else {
                                        monitor.clone()
                                    },
                                )),
                            ));
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        ui.add_space(2.0);
        if w::primary_button(
            ui,
            &p,
            &format!("+ {}", self.t("app_profiles.assign")),
            true,
        ) {
            let current = self
                .shared
                .lock()
                .current_app
                .as_ref()
                .map(|a| a.process_name.clone());
            self.assign = Some(AssignState::new(&settings, current.as_deref(), None));
        }
        ui.add_space(14.0);

        // Vertical-to-horizontal app list.
        w::section_label(ui, &p, &self.t("native.vertical_to_horizontal"));
        w::card(ui, &p, |ui| {
            w::muted(ui, &p, &self.t("native.vertical_to_horizontal_desc"));
            ui.add_space(4.0);
            let mut remove: Option<String> = None;
            for app in &settings.vertical_to_horizontal_apps {
                ui.horizontal(|ui| {
                    w::pill(ui, &display_process_name(app), p.text, p.card_soft);
                    if w::link_button(ui, &p, "×") {
                        remove = Some(app.clone());
                    }
                });
            }
            if let Some(app) = remove {
                self.patch(|s| s.vertical_to_horizontal_apps.retain(|a| a != &app));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let hint = self.t("native.manual_name");
                ui.add(
                    egui::TextEdit::singleline(&mut self.vertical_query)
                        .hint_text(hint)
                        .desired_width(240.0),
                );
                if w::secondary_button(
                    ui,
                    &p,
                    &self.t("common.add"),
                    !self.vertical_query.trim().is_empty(),
                ) {
                    let key = format!("{}.exe", canonical_process_key(&self.vertical_query));
                    self.vertical_query.clear();
                    if canonical_process_key(&key) != ".exe" {
                        self.patch(|s| {
                            if !s
                                .vertical_to_horizontal_apps
                                .iter()
                                .any(|a| canonical_process_key(a) == canonical_process_key(&key))
                            {
                                s.vertical_to_horizontal_apps.push(key);
                            }
                        });
                    }
                }
            });
        });
        ui.add_space(14.0);

        // Legacy excluded apps.
        w::section_label(ui, &p, &self.t("native.apps_excluded"));
        w::card(ui, &p, |ui| {
            if settings.excluded_apps.is_empty() {
                w::muted(ui, &p, &self.t("excluded.empty"));
            } else {
                for app in &settings.excluded_apps {
                    ui.horizontal(|ui| {
                        w::pill(ui, &display_process_name(app), p.text, p.card_soft);
                        if w::link_button(ui, &p, "×") {
                            let a = app.clone();
                            self.patch(|s| {
                                s.excluded_apps.retain(|x| {
                                    canonical_process_key(x) != canonical_process_key(&a)
                                })
                            });
                        }
                    });
                }
            }
            ui.add_space(4.0);
            if w::secondary_button(ui, &p, &format!("+ {}", self.t("excluded.add")), true) {
                self.excluded_add = Some(ExcludedState::new());
            }
        });
    }

    // -----------------------------------------------------------------------
    // Game mode
    // -----------------------------------------------------------------------

    fn tab_game_mode(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        if self
            .game_loaded_at
            .is_none_or(|t| t.elapsed() > Duration::from_secs(10))
        {
            self.load_running_apps(true);
            self.game_loaded_at = Some(Instant::now());
        }
        let current = self
            .shared
            .lock()
            .current_app
            .as_ref()
            .map(|a| canonical_process_key(&a.process_name));
        let current_is_game = current.as_ref().is_some_and(|c| {
            settings
                .game_mode_known_apps
                .iter()
                .any(|g| canonical_process_key(g) == *c)
        });
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("game_mode.auto_disable"),
                Some(&self.t("tabs.gamemode.description")),
                settings.game_mode_enabled,
                true,
            ) {
                self.patch(|s| s.game_mode_enabled = v);
            }
            ui.add_space(6.0);
            w::hsep(ui, &p);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("game_mode.status_label"))
                        .font(regular_font(12.5))
                        .color(p.muted),
                );
                if settings.game_mode_enabled && current_is_game {
                    w::status_pill(ui, &p, true, &self.t("game_mode.status_active"));
                } else {
                    w::status_pill(ui, &p, false, &self.t("game_mode.status_inactive"));
                }
                if let Some(app) = self.shared.lock().current_app.clone() {
                    ui.label(
                        RichText::new(app.process_name)
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                }
            });
        });
        ui.add_space(12.0);
        w::section_label(ui, &p, &self.t("game_mode.known_games"));
        w::card(ui, &p, |ui| {
            let known = settings.game_mode_known_apps.clone();
            let mut remove: Option<String> = None;
            ScrollArea::vertical()
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for game in &known {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(display_process_name(game))
                                    .font(regular_font(12.5))
                                    .color(p.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if w::link_button(ui, &p, "×") {
                                    remove = Some(game.clone());
                                }
                            });
                        });
                        ui.add_space(2.0);
                    }
                });
            if let Some(game) = remove {
                self.patch(|s| s.game_mode_known_apps.retain(|g| g != &game));
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            let game_hint = self.t("game_mode.search_placeholder");
            ui.add(
                egui::TextEdit::singleline(&mut self.game_query)
                    .hint_text(game_hint)
                    .desired_width(ui.available_width() - 80.0),
            );
            ui.add_space(4.0);
            let q = self.game_query.trim().to_ascii_lowercase();
            let mut add: Option<String> = None;
            if !q.is_empty() {
                let mut shown = 0usize;
                for app in self.running_apps.clone() {
                    let hay =
                        format!("{} {}", app.display_name, app.process_name).to_ascii_lowercase();
                    if hay.contains(&q)
                        && !known.iter().any(|g| {
                            canonical_process_key(g) == canonical_process_key(&app.process_name)
                        })
                    {
                        if shown < 6 {
                            shown += 1;
                            let label = format!("+ {}", display_process_name(&app.process_name));
                            if w::link_button(ui, &p, &label) {
                                add = Some(app.process_name.clone());
                            }
                        }
                    }
                }
                if w::secondary_button(ui, &p, &format!("+ {}", self.t("common.add")), true) {
                    add = Some(self.game_query.clone());
                }
            }
            if let Some(app) = add {
                let key = format!("{}.exe", canonical_process_key(&app));
                self.game_query.clear();
                if canonical_process_key(&key) != ".exe" {
                    self.patch(|s| {
                        if !s
                            .game_mode_known_apps
                            .iter()
                            .any(|g| canonical_process_key(g) == canonical_process_key(&key))
                        {
                            s.game_mode_known_apps.push(key);
                        }
                    });
                }
            }
            if q.is_empty() {
                w::tiny(ui, &p, &self.t("game_mode.empty_state"));
            }
        });
    }

    // -----------------------------------------------------------------------
    // Behavior
    // -----------------------------------------------------------------------

    fn tab_behavior(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();

        w::section_label(ui, &p, &self.t("tabs.behavior.title"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.auto_disable_windows_apps.title"),
                Some(&self.t("settings.auto_disable_windows_apps.desc")),
                settings.auto_disable_windows_apps,
                true,
            ) {
                self.patch(|s| s.auto_disable_windows_apps = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.force_enable_all.title"),
                Some(&self.t("settings.force_enable_all.desc")),
                settings.force_enable_all_apps,
                true,
            ) {
                self.patch(|s| s.force_enable_all_apps = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("settings.reduce_motion.title"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("settings.reduce_motion.desc"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let opts = [
                        (
                            RespectReduceMotion::Auto,
                            self.t("settings.reduce_motion.auto"),
                        ),
                        (
                            RespectReduceMotion::Always,
                            self.t("settings.reduce_motion.always"),
                        ),
                        (
                            RespectReduceMotion::Never,
                            self.t("settings.reduce_motion.never"),
                        ),
                    ];
                    if let Some(v) = w::select(
                        ui,
                        &p,
                        "reduce_motion",
                        &settings.respect_reduce_motion,
                        &opts,
                        190.0,
                        true,
                    ) {
                        self.patch(|s| s.respect_reduce_motion = v);
                    }
                });
            });
            ui.add_space(2.0);
            let os = self.shared.lock().os_reduce_motion;
            w::tiny(
                ui,
                &p,
                &self.t(if os {
                    "native.os_reduce_motion_on"
                } else {
                    "native.os_reduce_motion_off"
                }),
            );
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("settings.global_hotkey.title"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.global_hotkey.title"),
                Some(&self.t("settings.global_hotkey.desc")),
                settings.enable_global_hotkey,
                true,
            ) {
                self.patch(|s| s.enable_global_hotkey = v);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("settings.hotkey_accelerator.title"))
                        .font(regular_font(13.0))
                        .color(p.text),
                );
                let recording = self.hotkey_recording;
                let label = if recording {
                    self.t("native.hotkey_recording")
                } else {
                    let acc = settings.hotkey_accelerator.trim();
                    if acc.is_empty() {
                        self.t("native.hotkey_click")
                    } else {
                        acc.to_owned()
                    }
                };
                let fill = if recording { p.accent_soft } else { p.input };
                let btn = egui::Button::new(
                    RichText::new(label)
                        .font(regular_font(13.0))
                        .color(if recording { p.accent } else { p.text }),
                )
                .fill(fill)
                .stroke(Stroke::new(
                    1.0,
                    if recording { p.accent } else { p.border },
                ))
                .corner_radius(8)
                .min_size(Vec2::new(180.0, 32.0));
                if ui.add_enabled(settings.enable_global_hotkey, btn).clicked() {
                    self.hotkey_recording = !recording;
                    self.hotkey_note = None;
                }
                if recording {
                    if w::secondary_button(ui, &p, &self.t("native.hotkey_clear"), true) {
                        self.hotkey_recording = false;
                        self.hotkey_note = None;
                    }
                } else if settings.enable_global_hotkey
                    && !settings.hotkey_accelerator.trim().is_empty()
                {
                    if w::link_button(ui, &p, &self.t("native.hotkey_clear")) {
                        self.patch(|s| s.hotkey_accelerator.clear());
                    }
                }
            });
            if let Some(note) = &self.hotkey_note {
                ui.label(RichText::new(note).font(regular_font(11.5)).color(p.amber));
            }
            ui.label(
                RichText::new(self.t("native.hotkey_desc"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            let rt = self.shared.lock().runtime.clone();
            if let Some(err) = &rt.hotkey_error {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(self.tf("native.hotkey_error", &[("error", err.as_str())]))
                        .font(regular_font(11.5))
                        .color(p.red),
                );
            } else if settings.enable_global_hotkey && settings.hotkey_accelerator.trim().is_empty()
            {
                ui.label(
                    RichText::new(self.t("native.hotkey_none"))
                        .font(regular_font(11.5))
                        .color(p.amber),
                );
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("section.behavior"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.start_with_os.title"),
                Some(&self.t("settings.start_with_os.desc")),
                settings.start_with_os,
                true,
            ) {
                self.set_autostart(v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("settings.start_minimized.title"),
                Some(&self.t("settings.start_minimized.desc")),
                settings.start_minimized,
                true,
            ) {
                self.patch(|s| s.start_minimized = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("native.show_tray_state"),
                Some(&self.t("tray.quick_access")),
                settings.show_tray_icon_state,
                true,
            ) {
                self.patch(|s| s.show_tray_icon_state = v);
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("section.theme"));
        w::card(ui, &p, |ui| {
            let themes = [Theme::System, Theme::Light, Theme::Dark];
            let opts = [
                (Theme::System, self.t("settings.theme.System")),
                (Theme::Light, self.t("settings.theme.Light")),
                (Theme::Dark, self.t("settings.theme.Dark")),
            ];
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("settings.theme.title"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("settings.theme.desc"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let sel = themes
                        .iter()
                        .position(|t| *t == settings.theme)
                        .unwrap_or(0);
                    let labels = [
                        self.t("settings.theme.System"),
                        self.t("settings.theme.Light"),
                        self.t("settings.theme.Dark"),
                    ];
                    let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                    if let Some(i) = w::segmented(ui, &p, &refs, sel, true) {
                        self.patch(|s| s.theme = themes[i]);
                    }
                });
            });
            let _ = opts;
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(self.t("section.language"))
                            .font(regular_font(13.5))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(self.t("language.select_label"))
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let opts: Vec<(String, String)> = crate::i18n::LOCALES
                        .iter()
                        .map(|loc| (loc.to_string(), self.i18n.language_name(loc)))
                        .collect();
                    let cur = settings.language.clone();
                    if let Some(sel) =
                        w::select(ui, &p, "language_select", &cur, &opts, 190.0, true)
                    {
                        self.patch(|s| s.language = sel.clone());
                        self.i18n.set_locale(&sel);
                        self.language = sel;
                    }
                });
            });
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, &self.t("native.modifier_passthrough"));
        w::card(ui, &p, |ui| {
            w::muted(ui, &p, &self.t("native.modifier_passthrough_desc"));
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("native.ctrl_passthrough"),
                None,
                settings.modifier_passthrough.ctrl,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.ctrl = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("native.alt_passthrough"),
                None,
                settings.modifier_passthrough.alt,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.alt = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                &self.t("native.clear_inertia"),
                None,
                settings.modifier_passthrough.clear_inertia_on_press,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.clear_inertia_on_press = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("settings.quick_scroll_modifier.title"))
                        .font(regular_font(13.0))
                        .color(p.text),
                );
                let mods = [
                    QuickScrollModifier::None,
                    QuickScrollModifier::Ctrl,
                    QuickScrollModifier::Alt,
                    QuickScrollModifier::Shift,
                    QuickScrollModifier::CtrlAlt,
                ];
                let labels = [
                    self.t("settings.quick_scroll_modifier.none"),
                    self.t("settings.quick_scroll_modifier.ctrl"),
                    self.t("settings.quick_scroll_modifier.alt"),
                    self.t("settings.quick_scroll_modifier.shift"),
                    self.t("settings.quick_scroll_modifier.ctrl_alt"),
                ];
                let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                let sel = mods
                    .iter()
                    .position(|m| *m == settings.quick_scroll_modifier)
                    .unwrap_or(0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(i) = w::segmented(ui, &p, &refs, sel, true) {
                        self.patch(|s| s.quick_scroll_modifier = mods[i]);
                    }
                });
            });
            let mut qm = settings.quick_scroll_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.quick_scroll_mult.title"),
                &self.t("settings.quick_scroll_mult.desc"),
                &mut qm,
                1.0..=5.0,
                0.1,
                "×",
                1,
                2.5,
                settings.quick_scroll_modifier != QuickScrollModifier::None,
            ) {
                self.patch(|s| s.quick_scroll_multiplier = qm);
            }
            let mut pm = settings.precise_scroll_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.t("settings.precise_scroll_mult.title"),
                &self.t("settings.precise_scroll_mult.desc"),
                &mut pm,
                0.1..=1.0,
                0.05,
                "×",
                2,
                0.35,
                true,
            ) {
                self.patch(|s| s.precise_scroll_multiplier = pm);
            }
            w::tiny(ui, &p, &self.t("native.precision_alt_hint"));
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if w::secondary_button(ui, &p, &self.t("backup.title"), true) {
                self.open_backup();
            }
            if w::secondary_button(ui, &p, &self.t("native.replay_onboarding"), true) {
                self.onboarding = Some(super::dialogs::OnboardingState::new());
                self.onboarding_dismissed = false;
            }
            if w::danger_button(ui, &p, &self.t("settings.reset_to_default"), true) {
                self.confirm = Some(ConfirmState {
                    title: self.t("settings.reset_to_default"),
                    body: self.t("backup.reset_confirm_prompt"),
                    confirm_label: self.t("backup.reset_confirm_action"),
                    danger: true,
                    action: ConfirmAction::ResetAllSettings,
                });
            }
        });
    }

    // -----------------------------------------------------------------------
    // Stats
    // -----------------------------------------------------------------------

    fn tab_stats(&mut self, ui: &mut Ui) {
        let p = self.p;
        let stats = self.shared.stats();
        w::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("stats.today"))
                        .font(bold_font(16.0))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    w::pill(ui, &stats.date, p.muted, p.card_soft);
                    w::tiny(ui, &p, &self.t("stats.description"));
                });
            });
            ui.add_space(8.0);
            let cells: Vec<(String, String)> = vec![
                (
                    self.t("stats.distance"),
                    format_distance(stats.total_scroll_distance_px),
                ),
                (
                    self.t("stats.active_time"),
                    format_duration(stats.active_time_ms),
                ),
                (
                    self.t("stats.notches"),
                    format_int(stats.total_notches as f64),
                ),
                (
                    self.t("stats.peak_velocity"),
                    format!("{:.0} px/s", stats.peak_velocity),
                ),
                (
                    self.t("stats.profile_switches"),
                    format_int(stats.profile_switches as f64),
                ),
                (
                    self.t("stats.sessions"),
                    format!("1 · {}", self.t("native.tray_memory")),
                ),
            ];
            let cols = 3usize;
            let gap = 10.0;
            let cell_w =
                ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(110.0);
            egui::Grid::new("stats_grid")
                .num_columns(cols)
                .spacing([gap, gap])
                .show(ui, |ui| {
                    for (i, (label, value)) in cells.iter().enumerate() {
                        ui.allocate_ui_with_layout(
                            Vec2::new(cell_w, 64.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                Frame::new()
                                    .fill(p.card_soft)
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_min_size(Vec2::new(cell_w - 24.0, 42.0));
                                        ui.label(
                                            RichText::new(label)
                                                .font(regular_font(11.0))
                                                .color(p.muted),
                                        );
                                        ui.add_space(-2.0);
                                        ui.label(
                                            RichText::new(value.clone())
                                                .font(bold_font(16.0))
                                                .color(p.text),
                                        );
                                    });
                            },
                        );
                        if i % cols == cols - 1 {
                            ui.end_row();
                        }
                    }
                });
        });
        ui.add_space(12.0);
        w::section_label(ui, &p, &self.t("stats.top_apps"));
        w::card(ui, &p, |ui| {
            let top = stats.top_apps(6);
            if top.is_empty() {
                w::muted(ui, &p, &self.t("stats.description"));
            } else {
                let max = top.iter().map(|(_, v)| *v).fold(1.0f64, f64::max);
                for (proc, dist) in &top {
                    ui.horizontal(|ui| {
                        ui.set_min_height(22.0);
                        ui.label(
                            RichText::new(display_process_name(proc))
                                .font(regular_font(12.0))
                                .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format_distance(*dist))
                                    .font(regular_font(11.5))
                                    .color(p.muted),
                            );
                        });
                    });
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 7.0), Sense::hover());
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, CornerRadius::same(4), p.input);
                    let frac = (dist / max).clamp(0.0, 1.0) as f32;
                    let fill = egui::Rect::from_min_size(
                        rect.min,
                        Vec2::new((rect.width() * frac).max(3.0), rect.height()),
                    );
                    painter.rect_filled(fill, CornerRadius::same(4), p.accent);
                    ui.add_space(6.0);
                }
            }
        });
        ui.add_space(10.0);
        if w::danger_button(ui, &p, &self.t("native.stats_reset"), true) {
            self.confirm = Some(ConfirmState {
                title: self.t("native.stats_reset"),
                body: self.t("native.stats_reset_confirm"),
                confirm_label: self.t("native.stats_reset"),
                danger: true,
                action: ConfirmAction::ResetStats,
            });
        }
        w::tiny(ui, &p, &self.t("stats.description"));
    }

    // -----------------------------------------------------------------------
    // About
    // -----------------------------------------------------------------------

    fn tab_about(&mut self, ui: &mut Ui) {
        let p = self.p;
        w::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = &self.logo {
                    ui.add(egui::Image::new((tex.id(), Vec2::new(64.0, 64.0))));
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("SmoothScroll")
                                .font(bold_font(22.0))
                                .color(p.text),
                        );
                        w::pill(
                            ui,
                            &format!("v{}", env!("CARGO_PKG_VERSION")),
                            p.accent,
                            p.accent_soft,
                        );
                    });
                    ui.label(
                        RichText::new(self.t("native.subtitle"))
                            .font(regular_font(12.5))
                            .color(p.muted),
                    );
                    w::pill(ui, &self.t("native.badge"), p.green, p.green_soft);
                });
            });
            ui.add_space(8.0);
            w::body(ui, &p, &self.t("native.about_native_body"));
            ui.add_space(4.0);
            w::muted(ui, &p, &self.t("native.no_webview_note"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, &self.t("native.release_page"), true) {
                    let _ = platform::open_url(
                        "https://github.com/quangtruong2003/SmoothScroll/releases",
                    );
                }
                if w::secondary_button(ui, &p, &self.t("native.logs"), true) {
                    let dir = self.shared.lock().config_dir.join("logs");
                    let _ = platform::open_folder(&dir);
                }
                if w::secondary_button(ui, &p, &self.t("backup.title"), true) {
                    self.open_backup();
                }
            });
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, &self.t("native.welcome_highlights"));
        w::card(ui, &p, |ui| {
            let items = [
                (
                    self.t("native.engine_v3_native"),
                    self.t("native.engine_section_desc"),
                ),
                (
                    self.t("native.about_native_title"),
                    self.t("native.about_native_body"),
                ),
                (self.t("native.badge"), self.t("native.no_webview_note")),
            ];
            for (i, (title, body)) in items.iter().enumerate() {
                if i > 0 {
                    w::hsep(ui, &p);
                }
                ui.label(RichText::new(title).font(bold_font(13.0)).color(p.text));
                ui.label(RichText::new(body).font(regular_font(11.5)).color(p.muted));
                ui.add_space(2.0);
            }
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, &self.t("native.runtime"));
        w::card(ui, &p, |ui| {
            let rt = self.shared.lock().runtime.clone();
            let settings = self.settings();
            let rows = [
                (
                    self.t("settings.global_hotkey.title"),
                    if settings.enable_global_hotkey {
                        format!(
                            "{}: {}",
                            if rt.hotkey_ok { "OK" } else { "OFF" },
                            settings.hotkey_accelerator
                        )
                    } else {
                        self.t("native.hotkey_none")
                    },
                ),
                (
                    self.t("native.hook_ok"),
                    if rt.hook_ok {
                        self.t("native.hook_ok")
                    } else {
                        rt.hook_error
                            .clone()
                            .unwrap_or_else(|| self.t("native.hook_error"))
                    },
                ),
                (
                    self.t("native.pacing_compositor"),
                    if rt.compositor_active {
                        self.t("native.pacing_compositor")
                    } else {
                        self.t("native.pacing_timer")
                    },
                ),
                (
                    self.t("tray.profile_label"),
                    routing::profile_label(&settings, "", ""),
                ),
                (
                    self.t("native.os_reduce_motion_on"),
                    self.t(if self.shared.lock().os_reduce_motion {
                        "native.os_reduce_motion_on"
                    } else {
                        "native.os_reduce_motion_off"
                    }),
                ),
            ];
            for (i, (k, v)) in rows.iter().enumerate() {
                if i > 0 {
                    w::hsep(ui, &p);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).font(regular_font(12.0)).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(v).font(regular_font(12.0)).color(p.text));
                    });
                });
            }
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, &self.t("section.about"));
        w::card(ui, &p, |ui| {
            ui.label(
                RichText::new(self.t("native.credits"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(self.t("native.read_only_note"))
                    .font(regular_font(11.0))
                    .color(p.faint),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, &self.t("native.replay_onboarding"), true) {
                    self.onboarding = Some(super::dialogs::OnboardingState::new());
                    self.onboarding_dismissed = false;
                }
                if w::danger_button(ui, &p, &self.t("settings.reset_to_default"), true) {
                    self.confirm = Some(ConfirmState {
                        title: self.t("settings.reset_to_default"),
                        body: self.t("backup.reset_confirm_prompt"),
                        confirm_label: self.t("backup.reset_confirm_action"),
                        danger: true,
                        action: ConfirmAction::ResetAllSettings,
                    });
                }
            });
        });
        ui.add_space(8.0);
        w::tiny(
            ui,
            &p,
            &format!(
                "SmoothScroll {} · native Rust (egui {}) · Windows",
                env!("CARGO_PKG_VERSION"),
                "0.38"
            ),
        );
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

pub fn format_int(v: f64) -> String {
    let n = v.round() as i64;
    let s = n.abs().to_string();
    let mut out = String::new();
    let bytes = s.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

pub fn format_distance(px: f64) -> String {
    if px >= 1_000_000.0 {
        format!("{:.2} M px", px / 1_000_000.0)
    } else {
        format!("{} px", format_int(px))
    }
}

pub fn format_duration(ms: u64) -> String {
    let secs = ms / 1000;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}
