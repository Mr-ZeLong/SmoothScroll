//! Game mode tab for the settings window.

use super::*;

impl SmoothApp {
    pub(crate) fn tab_game_mode(&mut self, ui: &mut Ui) {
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
}
