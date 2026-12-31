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
        // Unlock/reset writes run on the background worker; do not start a
        // second one while the first is in flight.
        let busy = self.unlock_in_flight;
        w::modal_dialog(ctx, &p, "smoothscroll_confirm_modal", &title, 410.0, |ui| {
            ui.label(RichText::new(body).font(regular_font(13.0)).color(p.text));
            if busy {
                ui.add_space(4.0);
                w::tiny(ui, &p, self.t_ref("common.loading_settings"));
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, self.t_ref("common.cancel"), true) {
                    cancelled = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let clicked = if danger {
                        w::danger_button(ui, &p, &confirm_label, !busy)
                    } else {
                        w::primary_button(ui, &p, &confirm_label, !busy)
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
                // Resolve the display name before the profile is removed so the
                // success toast can interpolate it: `t("profiles.deleted")`
                // rendered the literal `{{name}}` placeholder in every locale
                // (audit P3-1). The name is captured here because the confirm
                // action only carries the id.
                let name = self
                    .settings()
                    .profiles
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.name.clone())
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| id.clone());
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
                    // Persisted edit: only confirm once the debounced save lands
                    // (immediate in `--ui-only` previews; never under write-lock),
                    // and rendered in the language that is live at that point.
                    self.toast_after_save_tf("profiles.deleted", &[("name", name.as_str())]);
                }
            }
            ConfirmAction::ResetAllSettings => {
                // Same persisted reset/unlock path as the write-lock dialog:
                // defaults (preserving language + onboarding), unlock saving,
                // save under the settings lock, and wake the runtime to
                // reconcile autostart. Replaces the old in-memory-only
                // `patch(|s| *s = AppSettings::default())`, which could reset
                // the UI language, re-open onboarding, and show "Saved" while
                // write-locked or when the debounced save never landed.
                self.reset_to_defaults("native.saved");
            }
            ConfirmAction::UnlockReset => {
                self.unlock_reset();
            }
            ConfirmAction::ImportBackup { path, settings } => {
                // The file was parsed off the frame thread when chosen (P2-5);
                // confirm applies that validated snapshot without re-reading it.
                // P2-10 residual: a backup exported before onboarding finished
                // (`onboarding_completed_at = None`) must not re-open the wizard
                // in an app that already completed it.
                let current_onboarding = self.settings().onboarding_completed_at;
                let next = crate::ui::logic::settings_after_import(settings, current_onboarding);
                self.patch(|s| *s = next);
                self.shared
                    .log(&format!("settings imported from {}", path.display()));
                // `patch` applies the imported language to the live I18n
                // dictionary immediately; the keyed success toast is deferred
                // until the debounced save commits (or the async save lands) and
                // rendered in that post-import language.
                self.toast_after_save_key("native.import_ok");
            }
        }
    }
}
