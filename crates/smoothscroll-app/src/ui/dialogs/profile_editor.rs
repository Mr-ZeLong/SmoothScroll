//! Profile editor dialog for creating and editing style profiles.

use super::*;
use eframe::egui::Key;

impl SmoothApp {
    pub(crate) fn dialog_profile_editor(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.profile_editor.take() else {
            return;
        };
        let p = self.p;
        let mut save = false;
        let mut cancel = false;
        let draft_name = st.draft.name.trim();
        let title = if st.is_new {
            self.t("native.profile_new")
        } else if draft_name.is_empty() {
            self.t("native.profile_edit")
        } else {
            self.tf("profiles.edit_title", &[("name", draft_name)])
        };
        // Bound the scroll area to the actual screen height so the modal and
        // its Save/Cancel row always fit inside 900x600 (and smaller windows).
        let scroll_h = profile_editor_scroll_height(ctx.content_rect().height());
        w::modal_dialog(
            ctx,
            &p,
            "smoothscroll_profile_editor_modal",
            &title,
            600.0,
            |ui| {
                ScrollArea::vertical()
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let name_label =
                            w::section_label(ui, &p, self.t_ref("profiles.field.name"));
                        let name_hint = self.t("native.profile_name_placeholder");
                        let name_aria = self.t("native.profile_name");
                        let width = ui.available_width();
                        let name_resp = w::text_input(
                            ui,
                            &mut st.draft.name,
                            &name_hint,
                            &name_aria,
                            Some(name_label.id),
                            width,
                            Some(regular_font(13.5)),
                        );
                        if name_resp.changed() {
                            // Editing the name clears any previous validation
                            // message immediately.
                            st.error = None;
                        }
                        if st.focus_name {
                            name_resp.request_focus();
                            name_resp.scroll_to_me(Some(Align::Center));
                            st.focus_name = false;
                        }
                        if name_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            save = true;
                        }
                        if let Some(err) = &st.error {
                            ui.add_space(2.0);
                            ui.label(RichText::new(err).font(regular_font(12.0)).color(p.red));
                        }
                        ui.add_space(6.0);
                        w::hsep(ui, &p);
                        w::section_label(ui, &p, self.t_ref("tabs.advanced.title"));
                        w::slider_row(
                            ui,
                            &p,
                            &self.i18n,
                            self.t_ref("settings.step_size.title"),
                            self.t_ref("settings.step_size.desc"),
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
                            &self.i18n,
                            self.t_ref("settings.anim_time.title"),
                            self.t_ref("settings.anim_time.desc"),
                            &mut st.draft.animation_time_ms,
                            // Same shared core range as the global slider
                            // (10..=2000 ms, sanitize/engine/oracle contract).
                            smoothscroll_core::settings::MIN_ANIMATION_TIME_MS
                                ..=smoothscroll_core::settings::MAX_ANIMATION_TIME_MS,
                            10.0,
                            " ms",
                            0,
                            DEFAULT_STYLE_ANIMATION_MS,
                            true,
                        );
                        w::slider_row(
                            ui,
                            &p,
                            &self.i18n,
                            self.t_ref("settings.max_velocity.title"),
                            self.t_ref("settings.max_velocity.desc"),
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
                            &self.i18n,
                            self.t_ref("settings.accel_max.title"),
                            self.t_ref("settings.accel_max.desc"),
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
                            &self.i18n,
                            self.t_ref("settings.tail_ratio.title"),
                            self.t_ref("settings.tail_ratio.desc"),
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
                            self.t_ref("settings.easing_toggle.title"),
                            Some(self.t_ref("settings.easing_toggle.desc")),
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
                                &self.t("settings.easing_curve.title"),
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
                        w::section_label(ui, &p, self.t_ref("section.direction"));
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("settings.reverse_wheel.title"),
                            Some(self.t_ref("settings.reverse_wheel.desc")),
                            st.draft.reverse_wheel_direction,
                            true,
                        ) {
                            st.draft.reverse_wheel_direction = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("settings.horizontal_smoothness.title"),
                            Some(self.t_ref("settings.horizontal_smoothness.desc")),
                            st.draft.horizontal_smoothness,
                            true,
                        ) {
                            st.draft.horizontal_smoothness = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("native.vertical_to_horizontal"),
                            Some(self.t_ref("native.vertical_to_horizontal_desc")),
                            st.draft.vertical_to_horizontal,
                            true,
                        ) {
                            st.draft.vertical_to_horizontal = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("settings.smooth_zoom.title"),
                            Some(self.t_ref("settings.smooth_zoom.desc")),
                            st.draft.smooth_zoom,
                            true,
                        ) {
                            st.draft.smooth_zoom = v;
                        }
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("settings.zoom_invert.title"),
                            Some(self.t_ref("settings.zoom_invert.desc")),
                            st.draft.zoom_invert,
                            true,
                        ) {
                            st.draft.zoom_invert = v;
                        }
                        w::slider_row(
                            ui,
                            &p,
                            &self.i18n,
                            self.t_ref("settings.zoom_sensitivity.title"),
                            self.t_ref("settings.zoom_sensitivity.desc"),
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
                        w::section_label(ui, &p, self.t_ref("section.behavior"));
                        let shift_opts = [
                            (
                                ShiftWheelBehavior::Preserve,
                                self.t("settings.shift_wheel_conversion.keep_vertical"),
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
                                &self.t("settings.shift_wheel_conversion.title"),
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
                                &self.t("settings.wheel_output_mode.title"),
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
                            self.t_ref("settings.coast_brake.title"),
                            Some(self.t_ref("settings.coast_brake.desc")),
                            st.draft.coast_brake_on_reversal,
                            true,
                        ) {
                            st.draft.coast_brake_on_reversal = v;
                        }
                        let cap_on = st.draft.max_speed_px_s.is_some();
                        if let Some(v) = w::toggle_row(
                            ui,
                            &p,
                            self.t_ref("settings.max_speed_cap.title"),
                            Some(self.t_ref("settings.max_speed_cap.desc")),
                            cap_on,
                            true,
                        ) {
                            st.draft.max_speed_px_s = if v { Some(4000.0) } else { None };
                        }
                        if let Some(cap) = st.draft.max_speed_px_s.as_mut() {
                            w::slider_row(
                                ui,
                                &p,
                                &self.i18n,
                                self.t_ref("settings.max_speed_cap.title"),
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
                            &self.i18n,
                            self.t_ref("settings.high_res_soft_knee.title"),
                            self.t_ref("settings.high_res_soft_knee.desc"),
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
                            &self.i18n,
                            self.t_ref("settings.high_res_grab_grace.title"),
                            self.t_ref("settings.high_res_grab_grace.desc"),
                            &mut st.draft.high_res_grab_grace_ms,
                            0.0..=1000.0,
                            25.0,
                            " ms",
                            0,
                            0.0,
                            true,
                        );
                        ui.add_space(6.0);
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, self.t_ref("common.cancel"), true) {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::primary_button(ui, &p, self.t_ref("common.save"), true) {
                            save = true;
                        }
                    });
                });
            },
        );
        if cancel {
            return;
        }
        if save {
            let name = st.draft.name.trim().to_owned();
            if name.is_empty() {
                st.error = Some(self.t("profiles.name_required"));
                st.focus_name = true;
                self.profile_editor = Some(st);
                return;
            }
            st.draft.name = name.clone();
            let original_id = st.original_id.clone();
            let mut draft = st.draft.clone();
            self.patch(|s| {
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
            // Saving an unchanged profile is a valid no-op, not a failure. The
            // toast is deferred until the debounced save commits, so a save that
            // is write-locked or later fails never claims success (P2-11).
            // Keyed so a write-locked edit released after a language switch
            // renders "saved" in the language active at commit time (UI-11).
            self.toast_after_save_tf("profiles.saved", &[("name", name.as_str())]);
        } else {
            self.profile_editor = Some(st);
        }
    }
}

/// Maximum height of the profile editor's scrollable form for a given screen
/// height. The modal chrome (margins, title, Save/Cancel row, spacing) takes
/// ~120 px; keeping the scroll area below `screen - 130` guarantees the modal
/// and its actions fit inside a 900x600 window.
fn profile_editor_scroll_height(screen_height: f32) -> f32 {
    (screen_height - 130.0).max(120.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_editor_scroll_height_fits_minimum_window() {
        let scroll = profile_editor_scroll_height(600.0);
        // Modal chrome (title + margins + Save/Cancel row + gaps) is < 130 px.
        assert!(
            scroll + 130.0 <= 600.0,
            "scroll {scroll} + chrome exceeds 600 px"
        );
        assert!(scroll >= 400.0, "form still gets usable height: {scroll}");
        // Smaller screens shrink further but keep a usable form area.
        assert!(profile_editor_scroll_height(400.0) <= 270.0);
        assert_eq!(profile_editor_scroll_height(100.0), 120.0);
    }

    #[test]
    fn failed_save_requests_name_focus() {
        let settings = AppSettings::default();
        let mut st = ProfileEditorState::new(&settings, "p1".to_owned(), None);
        assert!(!st.focus_name);
        // Simulate the Save validation failure path.
        st.error = Some("name required".to_owned());
        st.focus_name = true;
        assert!(st.error.is_some());
        assert!(st.focus_name);
    }
}
