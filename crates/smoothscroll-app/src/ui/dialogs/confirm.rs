//! Confirmation dialog for destructive profile actions.

use super::*;

impl SmoothApp {
    pub(crate) fn dialog_confirm(&mut self, ctx: &egui::Context) {
        let Some(st) = self.confirm.as_ref() else {
            return;
        };
        let p = self.p;
        let title = st.title.clone();
        let body = st.body.clone();
        let confirm_label = st.confirm_label.clone();
        let danger = st.danger;
        let action = st.action.clone();
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.set_width(410.0);
                ui.add_space(4.0);
                ui.label(RichText::new(body).font(regular_font(13.0)).color(p.text));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, self.t_ref("common.cancel"), true) {
                        cancelled = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let clicked = if danger {
                            w::danger_button(ui, &p, &confirm_label, true)
                        } else {
                            w::primary_button(ui, &p, &confirm_label, true)
                        };
                        if clicked {
                            confirmed = true;
                        }
                    });
                });
            });
        if cancelled {
            self.confirm = None;
            return;
        }
        if !confirmed {
            return;
        }
        self.confirm = None;
        match action {
            ConfirmAction::DeleteProfile(id) => {
                let mut removed = false;
                self.patch(|s| {
                    let in_use = s.app_profiles.values().any(|v| v == &id)
                        || s.app_monitor_profiles.iter().any(|b| b.profile_id == id)
                        || s.monitor_profiles.iter().any(|m| m.profile_id == id);
                    if !in_use {
                        s.profiles.retain(|p| p.id != id);
                        removed = true;
                    }
                });
                if removed {
                    self.push_toast(self.t("profiles.deleted"), ToastKind::Ok);
                }
            }
            ConfirmAction::ResetStats => {
                if self.reset_stats_from_ui() {
                    self.push_toast(self.t("native.stats_reset_done"), ToastKind::Ok);
                }
            }
            ConfirmAction::ResetAllSettings => {
                self.patch(|s| *s = AppSettings::default());
                self.push_toast(self.t("native.saved"), ToastKind::Ok);
            }
            ConfirmAction::UnlockReset => {
                self.unlock_reset();
            }
            ConfirmAction::ImportBackup(path) => {
                match crate::config::parse_imported_settings(&path) {
                    Ok(imported) => {
                        self.patch(|s| *s = imported);
                        let msg = self.t("native.import_ok");
                        self.push_toast(msg, ToastKind::Ok);
                    }
                    Err(err) => {
                        let msg = self.tf("native.import_fail", &[("error", &err)]);
                        self.push_toast(msg, ToastKind::Error);
                    }
                }
            }
        }
    }
}
