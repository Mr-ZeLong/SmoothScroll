//! Advanced tab for the settings window.

use super::*;
use crate::ui::logic::SimResult;

impl SmoothApp {
    pub(crate) fn tab_advanced(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();

        w::section_label(ui, &p, self.t_ref("section.advanced_scroll"));
        w::card(ui, &p, |ui| {
            let mut step = settings.step_size_px;
            if w::slider_row(
                ui,
                &p,
                &self.i18n,
                self.t_ref("settings.step_size.title"),
                self.t_ref("settings.step_size.desc"),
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
                &self.i18n,
                self.t_ref("settings.anim_time.title"),
                self.t_ref("settings.anim_time.desc"),
                &mut anim,
                // Shared core contract (`sanitize_animation_time_ms` +
                // engine/oracle clamp), not a UI-local literal: core unifies
                // this range on 10..=2000 ms.
                smoothscroll_core::settings::MIN_ANIMATION_TIME_MS
                    ..=smoothscroll_core::settings::MAX_ANIMATION_TIME_MS,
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
                &self.i18n,
                self.t_ref("settings.max_velocity.title"),
                self.t_ref("settings.max_velocity.desc"),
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
                &self.i18n,
                self.t_ref("settings.accel_max.title"),
                self.t_ref("settings.accel_max.desc"),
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
                &self.i18n,
                self.t_ref("settings.tail_ratio.title"),
                self.t_ref("settings.tail_ratio.desc"),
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

        w::section_label(ui, &p, self.t_ref("section.direction"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.reverse_wheel.title"),
                Some(self.t_ref("settings.reverse_wheel.desc")),
                settings.reverse_wheel_direction,
                true,
            ) {
                self.patch(|s| s.reverse_wheel_direction = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.horizontal_smoothness.title"),
                Some(self.t_ref("settings.horizontal_smoothness.desc")),
                settings.horizontal_smoothness,
                true,
            ) {
                self.patch(|s| s.horizontal_smoothness = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.horizontal_invert.title"),
                Some(self.t_ref("settings.horizontal_invert.desc")),
                settings.horizontal_invert,
                true,
            ) {
                self.patch(|s| s.horizontal_invert = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            {
                // Responsive row (UI-7): the combo's real width grows with the
                // selected option's text, so long translations would be
                // overlapped by the combo. The row keeps the original
                // side-by-side layout when it fits (default en/zh) and stacks
                // the combo below the label when it does not.
                let title = self.t("settings.shift_wheel_conversion.title");
                let desc = self.t("settings.shift_wheel_conversion.desc");
                let opts = [
                    (
                        ShiftWheelBehavior::Preserve,
                        self.t("settings.shift_wheel_conversion.keep_vertical"),
                    ),
                    (
                        ShiftWheelBehavior::ConvertToHorizontal,
                        self.t("native.vertical_to_horizontal"),
                    ),
                ];
                if let Some(v) = w::select_row(
                    ui,
                    &p,
                    "shift_behavior",
                    &title,
                    Some(&desc),
                    &title,
                    &settings.shift_wheel_behavior,
                    &opts,
                    210.0,
                    true,
                ) {
                    self.patch(|s| s.shift_wheel_behavior = v);
                }
            }
            ui.add_space(6.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.smooth_zoom.title"),
                Some(self.t_ref("settings.smooth_zoom.desc")),
                settings.smooth_zoom,
                true,
            ) {
                self.patch(|s| s.smooth_zoom = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.zoom_invert.title"),
                Some(self.t_ref("settings.zoom_invert.desc")),
                settings.zoom_invert,
                true,
            ) {
                self.patch(|s| s.zoom_invert = v);
            }
            let mut zs = settings.zoom_sensitivity;
            if w::slider_row(
                ui,
                &p,
                &self.i18n,
                self.t_ref("settings.zoom_sensitivity.title"),
                self.t_ref("settings.zoom_sensitivity.desc"),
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

        w::section_label(ui, &p, self.t_ref("settings.wheel_output_mode.title"));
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
            {
                let title = self.t("settings.wheel_output_mode.title");
                let desc = self.t("settings.wheel_output_mode.desc");
                if let Some(v) = w::select_row(
                    ui,
                    &p,
                    "wheel_output_mode",
                    &title,
                    Some(&desc),
                    &title,
                    &settings.wheel_output_mode,
                    &out_opts,
                    200.0,
                    true,
                ) {
                    self.patch(|s| s.wheel_output_mode = v);
                }
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.screen_span_scale.title"),
                Some(self.t_ref("settings.screen_span_scale.desc")),
                settings.screen_span_scale,
                true,
            ) {
                self.patch(|s| s.screen_span_scale = v);
            }
            let cap_on = settings.max_speed_px_s.is_some();
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.max_speed_cap.title"),
                Some(self.t_ref("settings.max_speed_cap.desc")),
                cap_on,
                true,
            ) {
                self.patch(|s| s.max_speed_px_s = if v { Some(4000.0) } else { None });
            }
            if let Some(mut cap) = settings.max_speed_px_s {
                if w::slider_row(
                    ui,
                    &p,
                    &self.i18n,
                    self.t_ref("settings.max_speed_cap.title"),
                    self.t_ref("settings.max_speed_cap.unlimited"),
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
                &self.i18n,
                self.t_ref("settings.high_res_soft_knee.title"),
                self.t_ref("settings.high_res_soft_knee.desc"),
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
                &self.i18n,
                self.t_ref("settings.high_res_grab_grace.title"),
                self.t_ref("settings.high_res_grab_grace.desc"),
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
                if settings.suspend_v3_motion {
                    self.t_ref("native.suspend")
                } else {
                    self.t_ref("native.v3_on")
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
                self.t_ref("motion_v3.suspend"),
                Some(self.t_ref("motion_v3.suspend_desc")),
                settings.suspend_v3_motion,
                true,
            ) {
                self.patch(|s| s.suspend_v3_motion = v);
            }
            if settings.suspend_v3_motion {
                w::tiny(ui, &p, self.t_ref("motion_v3.suspend_active"));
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
            // Group name for the radio cards (UI-10): screen readers hear
            // "Motion engine: Physics" instead of an isolated "Physics".
            let mode_group = self.t("motion_v3.mode");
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
            let mut card_ids: Vec<(MotionMode, egui::Id)> = Vec::new();
            let mut focused_mode: Option<MotionMode> = None;
            let gap = 8.0;
            let cols = 4usize;
            let card_w =
                ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(110.0);
            // Lay out every description up front at the real card width so the
            // cards can take the height the tallest wrapped description needs
            // (title row + description + bottom padding, never below the
            // historical 78 px). The old fixed 78 px height clipped the 4th
            // line of the English Physics/Adaptive descriptions and even more
            // in de/fr/ru/hi (UI-1). All four cards share the tallest height so
            // the Grid row stays aligned.
            let text_w = (card_w - 20.0).max(1.0);
            let cache_hit = self.v3_galley_cache.as_ref().is_some_and(|c| {
                c.locale == self.i18n.locale()
                    && (c.width - text_w).abs() < 0.01
                    && c.dark == self.dark
                    && c.high_contrast == self.high_contrast
            });
            if !cache_hit {
                let galleys: Vec<std::sync::Arc<egui::Galley>> = modes
                    .iter()
                    .map(|(_, _, desc)| {
                        ui.painter()
                            .layout(desc.clone(), regular_font(9.8), p.muted, text_w)
                    })
                    .collect();
                let desc_h = galleys.iter().map(|g| g.size().y).fold(0.0f32, f32::max);
                self.v3_galley_cache = Some(super::super::V3GalleyCache {
                    locale: self.i18n.locale().to_owned(),
                    width: text_w,
                    dark: self.dark,
                    high_contrast: self.high_contrast,
                    galleys,
                    desc_h,
                });
            }
            let (desc_h, desc_galleys) = {
                let cache = self
                    .v3_galley_cache
                    .as_ref()
                    .expect("V3 galley cache populated above");
                (cache.desc_h, cache.galleys.clone())
            };
            let card_h = v3_card_height(desc_h);
            egui::Grid::new("v3_modes")
                .num_columns(cols)
                .spacing([gap, gap])
                .show(ui, |ui| {
                    for (i, (mode, name, _desc)) in modes.iter().enumerate() {
                        let selected = current_mode == *mode;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                        let hovered = resp.hovered();
                        let focused = resp.has_focus();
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
                                if selected || focused { 1.5 } else { 1.0 },
                                if selected || focused {
                                    p.accent
                                } else {
                                    p.border
                                },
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
                        painter.galley(
                            egui::pos2(rect.left() + 10.0, rect.top() + 28.0),
                            desc_galleys[i].clone(),
                            p.muted,
                        );
                        if hovered {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        // `Sense::click()` makes the card focusable and
                        // Space/Enter activates it; expose role + selected
                        // state + grouped label to screen readers and paint the
                        // same accent outline as the selected state for focus.
                        let aria_name = w::grouped_aria(&mode_group, name);
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::RadioButton,
                                true,
                                selected,
                                aria_name.as_str(),
                            )
                        });
                        card_ids.push((*mode, resp.id));
                        if resp.has_focus() {
                            focused_mode = Some(*mode);
                            // Keep Left/Right for the roving radio-card handler.
                            ui.ctx().memory_mut(|m| {
                                m.set_focus_lock_filter(
                                    resp.id,
                                    egui::EventFilter {
                                        horizontal_arrows: true,
                                        ..Default::default()
                                    },
                                );
                            });
                        }
                        if resp.clicked() {
                            chosen = Some(*mode);
                        }
                        if i % cols == cols - 1 {
                            ui.end_row();
                        }
                    }
                });
            // Roving arrow-key focus across the single-row radio-card group:
            // Left/Right step by one card, Home/End jump to the first/last
            // mode; the selection follows the focus. Up/Down stay available
            // for normal spatial navigation out of the group.
            if let Some(cur) = focused_mode {
                let keys = ui.input(|i| {
                    (
                        i.key_pressed(Key::ArrowLeft),
                        i.key_pressed(Key::ArrowRight),
                        i.key_pressed(Key::Home),
                        i.key_pressed(Key::End),
                    )
                });
                if keys.0 || keys.1 || keys.2 || keys.3 {
                    let idx = modes.iter().position(|(m, _, _)| *m == cur).unwrap_or(0);
                    let target_idx = if keys.2 {
                        0
                    } else if keys.3 {
                        modes.len().saturating_sub(1)
                    } else {
                        let delta = if keys.0 { -1 } else { 1 };
                        crate::ui::logic::roving_step(idx, modes.len(), delta, true).unwrap_or(idx)
                    };
                    let target = modes[target_idx].0;
                    if let Some((_, id)) = card_ids.iter().find(|(m, _)| *m == target) {
                        ui.ctx().memory_mut(|m| m.request_focus(*id));
                    }
                    if target != cur {
                        chosen = Some(target);
                    }
                    ui.ctx().request_repaint();
                }
            }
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
                let group = self.t("motion_v3.precision");
                let precs = [Precision::Legacy, Precision::Unit, Precision::Twelve];
                let labels = [
                    self.t_ref("motion_v3.precision_legacy"),
                    self.t_ref("motion_v3.precision_fine"),
                    self.t_ref("motion_v3.precision_explicit"),
                ];
                let sel = precs
                    .iter()
                    .position(|x| *x == settings.motion_options.precision)
                    .unwrap_or(0);
                if let Some(i) = w::segmented(ui, &p, &group, &labels, sel, true) {
                    self.patch(|s| s.motion_options.precision = precs[i]);
                }
            }
            ui.add_space(6.0);
            // Inert setting: the engine always cancels remaining travel on
            // reversal, so show it forced on and non-editable.
            let _ = w::toggle_row(
                ui,
                &p,
                self.t_ref("motion_v3.reversal"),
                Some(self.t_ref("motion_v3.reversal_desc")),
                true,
                false,
            );
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("motion_v3.cadence"),
                Some(self.t_ref("motion_v3.cadence_desc")),
                settings.motion_options.detent_cadence,
                true,
            ) {
                self.patch(|s| s.motion_options.detent_cadence = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.easing_curve.Flick"),
                Some(self.t_ref("settings.easing_curve.FlickDescription")),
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
                self.t_ref("motion_v3.pacing"),
                Some(self.t_ref("motion_v3.pacing_desc")),
                settings.compositor_pacing,
                true,
            ) {
                self.patch(|s| s.compositor_pacing = v);
            }
            ui.horizontal(|ui| {
                w::muted(
                    ui,
                    &p,
                    &format!("{}:", self.t_ref("motion_v3.pacing_worker")),
                );
                w::pill(
                    ui,
                    &format!(
                        "{} · {}",
                        if runtime.compositor_active {
                            self.t_ref("native.pacing_compositor")
                        } else {
                            self.t_ref("native.pacing_timer")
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
            // Stack the description under the reset button so the long
            // translated description cannot clip at the 900x600 minimum width.
            if w::secondary_button(ui, &p, self.t_ref("native.reset_v3"), true) {
                self.patch(|s| {
                    // Match the built-in default feel: Fine output, no
                    // Adaptive/flick/cadence, Physics on, compositor pacing on.
                    // Keep unknown/forward-compatible motion fields across
                    // the reset so S-1 data round-trips through this action.
                    let extra = std::mem::take(&mut s.motion_options.extra);
                    s.motion_options = MotionOptions {
                        precision: Precision::Unit,
                        physics: true,
                        extra,
                        ..MotionOptions::default()
                    };
                    s.suspend_v3_motion = false;
                    s.compositor_pacing = true;
                    s.easing_mode = EasingMode::QuinticOut;
                    s.animation_easing = true;
                });
                self.toast_saved();
            }
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(self.t("motion_v3.description"))
                        .font(regular_font(11.0))
                        .color(p.muted),
                )
                .wrap(),
            );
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
            const SCENARIO_KEYS: [&str; 4] = [
                "motion_v3.demo_single",
                "motion_v3.demo_rolling",
                "motion_v3.demo_reversal",
                "motion_v3.demo_flick",
            ];
            let labels: Vec<&str> = SCENARIO_KEYS.iter().map(|key| self.t_ref(key)).collect();
            let sel = scenarios
                .iter()
                .position(|s| *s == self.ab.scenario)
                .unwrap_or(1);
            let label_refs: Vec<&str> = labels;
            let scenario_group = self.t("motion_v3.scenario");
            ui.label(
                RichText::new(self.t("motion_v3.scenario"))
                    .font(regular_font(12.5))
                    .color(p.muted),
            );
            ui.add_space(2.0);
            // The segmented selector compacts/wraps on its own when the ru/hi
            // scenario labels do not fit at the 900×600 minimum width (UI-7).
            if let Some(i) = w::segmented(ui, &p, &scenario_group, &label_refs, sel, true) {
                self.ab.scenario = scenarios[i];
                self.ab.reset();
            }
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("motion_v3.include_advanced"),
                None,
                self.ab.include_advanced,
                true,
            ) {
                self.ab.include_advanced = v;
                self.ab.reset();
            }
            self.ab.sync(settings);
            // A settings-only change inside the coalescing window is simulated
            // on a later frame; wake up when the window elapses so the final
            // slider value is rendered even after dragging stops.
            if self.ab.needs_sync(settings) {
                let wait = self.ab.coalesce_delay();
                if wait.is_zero() {
                    ui.ctx().request_repaint();
                } else {
                    // Round up to at least 1 ms so the wake-up lands at/after
                    // the window boundary rather than just before it.
                    ui.ctx()
                        .request_repaint_after(wait.max(Duration::from_millis(1)));
                }
            }
            // Playback controls.
            let (playhead, playing) = self.ab.playhead();
            if playing {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
            ui.add_space(4.0);
            // Borrow the cached simulations instead of cloning the series Vec
            // on every frame; before the first sync render empty defaults.
            let empty = SimResult::default();
            let a = self.ab.a.as_ref().unwrap_or(&empty);
            let b = self.ab.b.as_ref().unwrap_or(&empty);
            let max_abs = a.total.abs().max(b.total.abs()).max(1.0);
            let bar_w = (ui.available_width() - 150.0).max(120.0);
            for (label, sim, color) in [
                (self.t_ref("motion_v3.side_a"), a, p.muted),
                (self.t_ref("motion_v3.side_b"), b, p.accent),
            ] {
                let value = AbState::value_at(sim, playhead);
                let frac = (value.abs() / max_abs).clamp(0.0, 1.0) as f32;
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.text(
                    egui::pos2(rect.left(), rect.top() + 10.0),
                    Align2::LEFT_CENTER,
                    label,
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
                // Settle marker at the bar's end.
                painter.text(
                    egui::pos2(rect.right() - 2.0, rect.top() + 10.0),
                    Align2::RIGHT_CENTER,
                    format!("{:.0} ms", sim.settle_ms),
                    regular_font(10.5),
                    p.muted,
                );
                // Painted motion bars: expose each side's current value and
                // settle time as a localized image description + hover hint.
                let value_text = format!("{:.0}", value);
                let time_text = format!("{:.0}", playhead);
                let settle_text = format!("{:.0}", sim.settle_ms);
                let bar_aria = self.tf(
                    "native.a11y_ab_bar",
                    &[
                        ("side", label),
                        ("value", value_text.as_str()),
                        ("t", time_text.as_str()),
                        ("settle", settle_text.as_str()),
                    ],
                );
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &bar_aria));
                let _ = resp.on_hover_text(&bar_aria);
            }
            ui.add_space(4.0);
            // Stats grid: one label row per side, with four aligned cells.
            let cols = 4usize;
            let gap = 10.0;
            let cell_w =
                ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(70.0);
            for (side, sim) in [("A", a), ("B", b)] {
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
                        self.t_ref(if side == "B" {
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
                if w::primary_button(ui, &p, self.t_ref("motion_v3.play"), true) {
                    // Flush a coalesced slider edit first so playback starts
                    // from the values currently shown instead of being reset
                    // by the immediate resimulation on the next frame.
                    if self.ab.needs_sync(settings) {
                        self.ab.sync_now(settings);
                    }
                    self.ab.play();
                    // Start playback on the next frame immediately: the 16 ms
                    // `playing` repaint request above ran before this click,
                    // so without this the first playback frame can wait a
                    // full repaint interval.
                    ui.ctx().request_repaint();
                }
                if w::secondary_button(ui, &p, self.t_ref("motion_v3.reset_preview"), true) {
                    self.ab.reset();
                }
            });
        });
    }
}

/// Height of one Engine V3 mode card: the 28 px title row, the wrapped
/// description's galley height, and 8 px bottom padding. Never below the
/// historical 78 px minimum so short descriptions keep their old look, and all
/// four cards use the tallest description so the Grid row stays aligned.
fn v3_card_height(desc_height: f32) -> f32 {
    (28.0 + desc_height.max(0.0) + 8.0).max(78.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    /// UI-1: each Engine V3 card must be tall enough for its wrapped
    /// description at both the default 1040 window and the 900×600 minimum
    /// window, in every bundled locale. The old fixed 78 px height clipped the
    /// 4th line of the English Physics/Adaptive descriptions and even more in
    /// de/fr/ru/hi.
    #[test]
    fn v3_card_height_fits_every_locale_description() {
        let ctx = egui::Context::default();
        crate::ui::theme::install_fonts(&ctx);
        let p = crate::ui::theme::palette(true);
        let mut checked = 0usize;
        let mut old_clipped = 0usize;
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            for loc in crate::i18n::LOCALES {
                let i18n = I18n::new(loc);
                let descs = [
                    i18n.t("motion_v3.legacy_desc"),
                    i18n.t("motion_v3.pulse_desc"),
                    i18n.t("settings.easing_curve.PhysicsDescription"),
                    i18n.t("settings.easing_curve.AdaptiveDescription"),
                ];
                // Text widths from the audit: 155.5 px at the default 1040
                // window, 120.5 px at the 900×600 minimum (card width - 20).
                for text_width in [155.5_f32, 120.5_f32] {
                    let heights: Vec<f32> = descs
                        .iter()
                        .map(|d| {
                            ui.painter()
                                .layout(
                                    d.clone(),
                                    regular_font(9.8),
                                    p.muted,
                                    text_width,
                                )
                                .size()
                                .y
                        })
                        .collect();
                    let tallest = heights.iter().copied().fold(0.0f32, f32::max);
                    let card_h = v3_card_height(tallest);
                    for (desc, h) in descs.iter().zip(&heights) {
                        checked += 1;
                        // Description starts at y = 28; its last line must end
                        // above the card bottom (8 px bottom padding).
                        assert!(
                            28.0 + *h + 8.0 <= card_h + 0.01,
                            "{loc}: description {desc:?} height {h} does not fit card {card_h} (text width {text_width})"
                        );
                        // Record that the old fixed 78 px height would clip the
                        // text (height > 78 - 28 = 50 px) so the test proves it
                        // is guarding real clipping, not a vacuous invariant.
                        if *h > 50.0 {
                            old_clipped += 1;
                        }
                    }
                }
            }
        });
        out.drop_without_applying_deltas();
        assert_eq!(checked, crate::i18n::LOCALES.len() * 4 * 2);
        assert!(
            old_clipped > 0,
            "expected at least one description taller than the old 50 px text area"
        );
    }

    /// The historical minimum is preserved for short (1–2 line) descriptions,
    /// while long ones grow by exactly the galley height + padding.
    #[test]
    fn v3_card_height_grows_from_the_78px_minimum() {
        assert_eq!(v3_card_height(0.0), 78.0);
        assert_eq!(v3_card_height(f32::NAN), 78.0);
        assert_eq!(v3_card_height(42.3), 78.3);
        let four_lines = 56.4; // 4 * 14.1 logical px (audit's line step)
        let h = v3_card_height(four_lines);
        assert_eq!(h, 28.0 + four_lines + 8.0);
        assert!(h > 78.0, "4-line English descriptions must grow past 78 px");
        assert!(28.0 + four_lines <= h - 8.0);
    }
}
