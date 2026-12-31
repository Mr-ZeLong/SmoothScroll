//! About tab for the settings window.

use super::*;

impl SmoothApp {
    pub(crate) fn tab_about(&mut self, ui: &mut Ui) {
        let p = self.p;
        w::card(ui, &p, |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = &self.logo {
                    ui.add(
                        egui::Image::new((tex.id(), Vec2::new(64.0, 64.0)))
                            .alt_text("SmoothScroll"),
                    );
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("SmoothScroll")
                                .font(bold_font(22.0))
                                .color(p.text),
                        );
                        w::pill(
                            ui,
                            &format!("v{}", env!("CARGO_PKG_VERSION")),
                            p.accent,
                            p.accent_soft,
                        );
                    });
                    ui.label(
                        RichText::new(self.t("native.subtitle"))
                            .font(regular_font(12.5))
                            .color(p.muted),
                    );
                    w::pill(ui, self.t_ref("native.badge"), p.green, p.green_soft);
                });
            });
            ui.add_space(8.0);
            w::body(ui, &p, self.t_ref("native.about_native_body"));
            ui.add_space(4.0);
            w::muted(ui, &p, self.t_ref("native.lightweight_note"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, self.t_ref("native.release_page"), true) {
                    let _ =
                        platform::open_url("https://github.com/Mr-ZeLong/SmoothScroll/releases");
                }
                if w::secondary_button(ui, &p, self.t_ref("native.logs"), true) {
                    let dir = self.shared.lock().config_dir.join("logs");
                    if platform::open_folder(&dir).is_err() {
                        self.push_toast(self.t("errors.open_logs_failed"), ToastKind::Error);
                    }
                }
                if w::secondary_button(ui, &p, self.t_ref("backup.title"), true) {
                    self.open_backup();
                }
            });
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, self.t_ref("native.welcome_highlights"));
        w::card(ui, &p, |ui| {
            let items = [
                (
                    self.t("native.engine_v3_native"),
                    self.t("native.engine_section_desc"),
                ),
                (
                    self.t("native.about_native_title"),
                    self.t("native.about_native_body"),
                ),
                (self.t("native.badge"), self.t("native.lightweight_note")),
            ];
            for (i, (title, body)) in items.iter().enumerate() {
                if i > 0 {
                    w::hsep(ui, &p);
                }
                ui.label(RichText::new(title).font(bold_font(13.0)).color(p.text));
                ui.label(RichText::new(body).font(regular_font(11.5)).color(p.muted));
                ui.add_space(2.0);
            }
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, self.t_ref("native.runtime"));
        w::card(ui, &p, |ui| {
            let rt = self.shared.lock().runtime.clone();
            let current_app = self.shared.lock().current_app.clone();
            let settings = self.settings();
            let os_reduce_motion = self.shared.lock().os_reduce_motion;
            let acc = settings.hotkey_accelerator.trim();
            let hotkey_status = if !settings.enable_global_hotkey || acc.is_empty() {
                // Disabled, or enabled with no accelerator bound (e.g. after
                // clicking "Clear"): don't print a dangling "OK: " status.
                self.t("native.hotkey_none")
            } else {
                format!(
                    "{}: {}",
                    self.t(if rt.hotkey_ok {
                        "native.hotkey_status_ok"
                    } else {
                        "native.hotkey_status_off"
                    }),
                    acc
                )
            };
            // Neutral row labels with state in the value column; the hook row
            // never repeats "Mouse hook active" on both sides, and the
            // pre-snapshot/default `(false, None)` state reads as unknown
            // instead of failed (mirrors the sidebar and tray panel).
            let hook_status = if rt.hook_ok {
                self.t("native.hook_ok")
            } else if let Some(err) = &rt.hook_error {
                err.clone()
            } else {
                self.t("native.hook_unknown")
            };
            let rows = [
                (self.t("settings.global_hotkey.title"), hotkey_status),
                (self.t("native.hook"), hook_status),
                (
                    self.t("native.pacing"),
                    if rt.compositor_active {
                        self.t("native.pacing_compositor")
                    } else {
                        self.t("native.pacing_timer")
                    },
                ),
                (
                    self.t("tray.profile_label"),
                    // Localized effective profile for the current app (or the
                    // localized global default) instead of the core's
                    // hard-coded English label (UI-6).
                    effective_profile_label(&self.i18n, &settings, current_app.as_ref()),
                ),
                (
                    self.t("native.reduce_motion"),
                    self.t(if os_reduce_motion {
                        "native.os_reduce_motion_on"
                    } else {
                        "native.os_reduce_motion_off"
                    }),
                ),
            ];
            for (i, (k, v)) in rows.iter().enumerate() {
                if i > 0 {
                    w::hsep(ui, &p);
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).font(regular_font(12.0)).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(v).font(regular_font(12.0)).color(p.text));
                    });
                });
            }
        });
        ui.add_space(12.0);

        w::section_label(ui, &p, self.t_ref("section.about"));
        w::card(ui, &p, |ui| {
            ui.label(
                RichText::new(self.t("native.credits"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            ui.add_space(2.0);
            // In-process previews (`--ui-only`, tests) never persist edits;
            // only the on-demand UI child saves straight to disk.
            let note = if self.direct_save {
                self.t("native.read_only_note")
            } else {
                self.t("native.preview_note")
            };
            ui.label(RichText::new(note).font(regular_font(11.0)).color(p.faint));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, self.t_ref("native.replay_onboarding"), true) {
                    self.onboarding = Some(super::super::dialogs::OnboardingState::new());
                    self.onboarding_dismissed = false;
                }
                if w::danger_button(
                    ui,
                    &p,
                    self.t_ref("settings.reset_to_default"),
                    !self.unlock_in_flight,
                ) {
                    self.confirm = Some(ConfirmState {
                        title: self.t("settings.reset_to_default"),
                        body: self.t("backup.reset_confirm_prompt"),
                        confirm_label: self.t("backup.reset_confirm_action"),
                        danger: true,
                        action: ConfirmAction::ResetAllSettings,
                    });
                }
            });
        });
        ui.add_space(8.0);
        // The egui version is intentionally omitted: egui exposes no
        // compile-time version constant, and a hardcoded literal goes stale on
        // every dependency upgrade.
        w::tiny(
            ui,
            &p,
            &self.tf("native.footer", &[("version", env!("CARGO_PKG_VERSION"))]),
        );
    }
}
