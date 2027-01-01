//! Onboarding wizard: welcome/step flow and the try-it card.

use super::*;

impl SmoothApp {
    pub(crate) fn dialog_onboarding(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.onboarding.take() else {
            return;
        };
        let p = self.p;
        let step = state.step;
        let replay = state.replay;
        let mut back = false;
        let mut skip = false;
        let mut start = false;
        let mut finish = false;

        // Modal rather than a floating Window: blocks the settings page behind
        // the wizard and traps focus/scroll. No heading here because step 1
        // paints "Welcome to SmoothScroll" and step 2 its own step title.
        w::modal_dialog(ctx, &p, "smoothscroll_onboarding_modal", "", 600.0, |ui| {
            match step {
                0 => {
                    ui.label(
                        RichText::new(self.t("onboarding_intro.title"))
                            .font(bold_font(20.0))
                            .color(p.text),
                    );
                    ui.add_space(2.0);
                    w::muted(ui, &p, self.t_ref("onboarding_intro.body"));
                    ui.add_space(12.0);
                    if w::primary_button(ui, &p, self.t_ref("onboarding_intro.start"), true) {
                        start = true;
                    }
                }
                _ => {
                    w::subheading(ui, &p, self.t_ref("onboarding.step3.title"));
                    w::muted(ui, &p, self.t_ref("onboarding.step3.subtitle"));
                    ui.add_space(8.0);
                    self.onboarding_try_card(ui, &mut state);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if w::secondary_button(ui, &p, self.t_ref("onboarding.back"), true) {
                            back = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if w::primary_button(ui, &p, self.t_ref("onboarding.finish"), true) {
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
                    if w::link_button(ui, &p, self.t_ref("onboarding_intro.skip")) {
                        skip = true;
                    }
                });
            });
        });

        if start {
            // Advance to the try-it card without touching or persisting
            // settings. The try-it card paints its sample lines from wheel
            // input, so it does not depend on the applied feel; applying the
            // built-in defaults is deferred to "finish" so re-running the
            // wizard (About / Behavior "Re-run setup wizard"), Back → Skip, or
            // closing the window can never overwrite the user's tuned settings
            // (audit P2-2). Skipping keeps the current tuning; finishing
            // applies the single built-in default feel.
            state.step = 1;
        }
        let mut restore = true;
        if back {
            state.step = 0;
        }
        if finish {
            restore = false;
            self.onboarding = None;
            let ts = SmoothApp::now_unix_ms();
            // First-run finish applies the built-in default feel; replaying
            // the wizard only marks onboarding complete so custom tuning is
            // never overwritten by a replay (explicit reset is separate).
            self.patch(|s| {
                crate::ui::logic::finish_onboarding(s, replay, ts);
            });
            self.toast_saved();
        }
        if skip {
            restore = false;
            self.dismiss_onboarding();
        }
        if restore && self.onboarding.is_none() {
            self.onboarding = Some(state);
        }
    }

    fn onboarding_try_card(&mut self, ui: &mut Ui, state: &mut OnboardingState) {
        let p = self.p;
        let id = egui::Id::unique("onboarding_scroll_card");
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover());
        let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        let resp = ui.interact(rect, id, Sense::hover());
        // Painted scroll-preview animation: describe it for screen readers
        // and show the same text on hover.
        let preview_aria = self.t("native.a11y_try_preview");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &preview_aria));
        let _ = resp.on_hover_text(&preview_aria);
        // Accumulate wheel input into the card's own state (passed in because
        // the dialog `take()`s `self.onboarding` while rendering) so the demo
        // lines keep moving across frames instead of snapping back each frame.
        // When the wheel is idle the offset eases back toward the start.
        let dt = ui.ctx().input(|i| i.stable_dt).clamp(0.0, 0.1);
        let was_scrolled = state.scroll_px.abs() > 0.01;
        if scroll.abs() > 0.01 {
            state.scroll_px = (state.scroll_px + scroll * 0.8).clamp(-40.0, 140.0);
        } else {
            state.scroll_px *= (1.0 - 3.0 * dt).max(0.0);
            if state.scroll_px.abs() < 0.5 {
                state.scroll_px = 0.0;
            }
        }
        // Keep repainting while the preview is moving or easing back to rest.
        if scroll.abs() > 0.01 || was_scrolled || state.scroll_px != 0.0 {
            ui.ctx().request_repaint();
        }
        let scroll_px = state.scroll_px;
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
    }
}
