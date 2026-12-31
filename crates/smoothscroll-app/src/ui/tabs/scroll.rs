//! Scroll tab for the settings window.

use super::*;

impl SmoothApp {
    pub(crate) fn tab_scroll(&mut self, ui: &mut Ui) {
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
                                self.t_ref("tray.current_app.heading"),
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
                    if let Some(v) = w::toggle(
                        ui,
                        &p,
                        settings.enabled,
                        true,
                        self.t_ref("tray.smooth_scrolling"),
                    ) {
                        self.patch(|s| s.enabled = v);
                        if v {
                            self.toast_saved();
                        }
                    }
                });
            });
        });
        ui.add_space(14.0);

        // Animation.
        w::section_label(ui, &p, self.t_ref("section.animation"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.easing_toggle.title"),
                Some(self.t_ref("settings.easing_toggle.desc")),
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
                        &self.t("settings.easing_curve.title"),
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
            let easing_name = easing_opts
                .iter()
                .find(|(m, _)| *m == settings.easing_mode)
                .map(|(_, label)| label.as_str())
                .unwrap_or("");
            let tail = format!("{:.1}", settings.tail_to_head_ratio);
            let curve_aria = self.tf(
                "native.a11y_curve_preview",
                &[("mode", easing_name), ("tail", tail.as_str())],
            );
            let _ = w::curve_preview(
                ui,
                &p,
                settings.easing_mode,
                settings.tail_to_head_ratio,
                settings.animation_easing,
                92.0,
                &curve_aria,
            );
            w::tiny(ui, &p, self.t_ref("settings.easing_curve.preview"));
            if matches!(
                settings.motion_mode(),
                MotionMode::Physics | MotionMode::Adaptive
            ) {
                w::tiny(ui, &p, self.t_ref("settings.easing_curve.physics_note"));
            }
        });
        ui.add_space(14.0);
        w::section_label(ui, &p, self.t_ref("native.runtime"));
        w::card(ui, &p, |ui| {
            let runtime = self.shared.lock().runtime.clone();
            let current_app = self.shared.lock().current_app.clone();
            let v3 = settings.motion_mode() != MotionMode::Legacy && !settings.suspend_v3_motion;
            let rows = [
                (
                    self.t("native.engine_label"),
                    format!(
                        "{} · {}",
                        match settings.motion_mode() {
                            MotionMode::Legacy => self.t_ref("motion_v3.mode_legacy"),
                            MotionMode::Pulse => self.t_ref("motion_v3.mode_pulse"),
                            MotionMode::Physics => self.t_ref("motion_v3.mode_physics"),
                            MotionMode::Adaptive => self.t_ref("motion_v3.mode_adaptive"),
                        },
                        if v3 {
                            self.t_ref("native.v3_on")
                        } else {
                            self.t_ref("native.v3_off")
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
                    // Localized label for the profile that really applies to
                    // the current app (or the localized global default):
                    // `routing::profile_label` returns hard-coded English.
                    effective_profile_label(&self.i18n, &settings, current_app.as_ref()),
                ),
                (
                    self.t("native.tray_memory"),
                    self.t("native.lightweight_note"),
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
}
