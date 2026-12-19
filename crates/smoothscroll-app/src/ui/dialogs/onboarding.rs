//! Onboarding wizard: welcome/step flow and the try-it card.

use super::*;

impl SmoothApp {
    pub(crate) fn dialog_onboarding(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.onboarding.take() else {
            return;
        };
        let p = self.p;
        let step = state.step;
        let mut back = false;
        let mut skip = false;
        let mut start = false;
        let mut finish = false;

        egui::Window::new("SmoothScroll")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.set_width(600.0);
                ui.add_space(4.0);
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
                        self.onboarding_try_card(ui);
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if w::secondary_button(ui, &p, self.t_ref("onboarding.back"), true) {
                                back = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if w::primary_button(ui, &p, self.t_ref("onboarding.finish"), true)
                                {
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
            // Apply the single built-in feel before showing the try-it card so
            // the preview is truthful even when re-running the wizard from
            // custom settings. Finishing keeps it; skipping keeps it too.
            self.patch(|s| s.apply_default_style());
            state.applied = true;
            state.step = 1;
        }
        let mut restore = true;
        if back {
            state.step = 0;
        }
        if finish {
            let applied = state.applied;
            restore = false;
            self.onboarding = None;
            let ts = SmoothApp::now_unix_ms();
            self.patch(|s| {
                if !applied {
                    s.apply_default_style();
                }
                s.onboarding_completed_at = Some(ts);
            });
            self.push_toast(self.t("native.saved"), ToastKind::Ok);
        }
        if skip {
            restore = false;
            self.dismiss_onboarding();
        }
        if restore && self.onboarding.is_none() {
            self.onboarding = Some(state);
        }
    }

    fn onboarding_try_card(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let id = egui::Id::unique("onboarding_scroll_card");
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), Sense::hover());
        let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        let _ = ui.interact(rect, id, Sense::hover());
        let mut scroll_px = scroll;
        if let Some(state) = self.onboarding.as_mut() {
            if scroll_px.abs() > 0.01 {
                state.scroll_px = (state.scroll_px + scroll_px * 0.6).clamp(0.0, 140.0);
                state.scroll_anim = 1.0;
            }
            state.scroll_anim *= 0.94;
            scroll_px = state.scroll_px;
        }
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
        let _ = settings;
    }
}
