//! Excluded-apps dialog (apps ignored by SmoothScroll).

use super::*;

impl SmoothApp {
    pub(crate) fn dialog_excluded(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.excluded_add.take() else {
            return;
        };
        let p = self.p;
        let mut add: Option<String> = None;
        let mut cancel = false;
        let mut refresh = false;
        egui::Window::new(self.t("excluded.dialog.title"))
            .collapsible(false)
            .resizable(true)
            .default_width(500.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                w::muted(ui, &p, self.t_ref("excluded.dialog.desc"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .hint_text(self.t("excluded.dialog.filter"))
                            .desired_width(340.0),
                    );
                    if w::link_button(ui, &p, self.t_ref("apppicker.refresh")) {
                        refresh = true;
                    }
                });
                ui.add_space(4.0);
                let q = st.query.trim().to_ascii_lowercase();
                ScrollArea::vertical()
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for app in st.running.iter() {
                            let hay = format!("{} {}", app.display_name, app.process_name)
                                .to_ascii_lowercase();
                            if !q.is_empty() && !hay.contains(&q) {
                                continue;
                            }
                            let label = if app.display_name.trim().is_empty()
                                || app.display_name.eq_ignore_ascii_case(&app.process_name)
                            {
                                app.process_name.clone()
                            } else {
                                format!("{}  ·  {}", app.display_name, app.process_name)
                            };
                            let btn = egui::Button::new(
                                RichText::new(label).font(regular_font(12.5)).color(p.text),
                            )
                            .fill(p.input)
                            .corner_radius(7)
                            .min_size(Vec2::new(ui.available_width(), 28.0));
                            if ui.add(btn).clicked() {
                                add = Some(canonical_process_key(&app.process_name));
                            }
                        }
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.manual)
                            .hint_text(self.t("excluded.dialog.manual"))
                            .desired_width(280.0),
                    );
                    if w::primary_button(
                        ui,
                        &p,
                        self.t_ref("excluded.dialog.manual_button"),
                        !st.manual.trim().is_empty(),
                    ) {
                        add = Some(canonical_process_key(&st.manual));
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, self.t_ref("excluded.dialog.cancel"), true) {
                        cancel = true;
                    }
                });
            });
        if refresh {
            st.running = platform::list_running_apps();
        }
        if cancel {
            return;
        }
        if let Some(name) = add {
            let key = canonical_process_key(&name);
            if key.is_empty() {
                self.excluded_add = Some(st);
                return;
            }
            self.patch(|s| {
                if !s
                    .excluded_apps
                    .iter()
                    .any(|a| canonical_process_key(a) == key)
                {
                    s.excluded_apps.push(format!("{key}.exe"));
                }
            });
            let msg = self.tf("excluded.added", &[("name", &format!("{key}.exe"))]);
            self.push_toast(msg, ToastKind::Ok);
        } else {
            self.excluded_add = Some(st);
        }
    }
}
