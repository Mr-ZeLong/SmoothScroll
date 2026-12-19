//! Stats tab for the settings window.

use super::*;

impl SmoothApp {
    pub(crate) fn tab_stats(&mut self, ui: &mut Ui) {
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
}
