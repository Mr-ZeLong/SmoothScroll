//! Compact tray quick panel (right-click the tray icon). Shares the single
//! root eframe window with the settings screen and switches mode in place.

use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use smoothscroll_core::settings::{display_process_name, PROFILE_DISABLED};

use super::theme::{bold_font, regular_font};
use super::widgets as w;
use super::SmoothApp;

impl SmoothApp {
    pub(crate) fn tray_panel_ui(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let ctx = ui.ctx().clone();
        let current = self.shared.lock().current_app.clone();

        Frame::new()
            .fill(p.sidebar)
            .inner_margin(Margin::symmetric(18, 16))
            .show(ui, |ui| {
                // Header.
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo {
                        ui.add(
                            egui::Image::new((tex.id(), Vec2::new(38.0, 38.0)))
                                .alt_text("SmoothScroll"),
                        );
                    }
                    ui.vertical(|ui| {
                        ui.add_space(1.0);
                        ui.label(
                            RichText::new("SmoothScroll")
                                .font(bold_font(17.0))
                                .color(p.text),
                        );
                        ui.add_space(-4.0);
                        ui.label(
                            RichText::new(self.t("native.badge"))
                                .font(regular_font(10.5))
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close = egui::Button::new(
                            RichText::new("×").font(regular_font(13.0)).color(p.muted),
                        )
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(6)
                        .min_size(Vec2::new(26.0, 26.0));
                        let close_label = self.t("common.close");
                        let close_resp = ui.add(close).on_hover_text(close_label.clone());
                        // The painted glyph "×" is not a useful accessible
                        // name: expose the localized "Close" label instead.
                        close_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                close_label.as_str(),
                            )
                        });
                        if close_resp.clicked() {
                            self.close_self(&ctx);
                        }
                        w::status_pill(
                            ui,
                            &p,
                            settings.enabled,
                            self.t_ref(if settings.enabled {
                                "tray.status_on"
                            } else {
                                "tray.status_off"
                            }),
                        );
                    });
                });
                ui.add_space(12.0);

                // Current app card.
                let app_process = current.as_ref().map(|a| a.process_name.clone());
                let app_display = current
                    .as_ref()
                    .map(|a| {
                        if a.display_name.trim().is_empty()
                            || a.display_name.eq_ignore_ascii_case(&a.process_name)
                        {
                            display_process_name(&a.process_name)
                        } else {
                            a.display_name.clone()
                        }
                    })
                    .unwrap_or_else(|| self.t("native.unknown"));
                let app_disabled = app_process
                    .as_ref()
                    .is_some_and(|proc| settings.app_profile_entry(proc) == Some(PROFILE_DISABLED));
                w::card(ui, &p, |ui| {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                        let painter = ui.painter_at(rect);
                        painter.circle_filled(rect.center(), 18.0, p.accent_soft);
                        let initial = app_display
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string();
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            initial,
                            bold_font(15.0),
                            p.accent,
                        );
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(app_display)
                                    .font(bold_font(14.0))
                                    .color(p.text),
                            );
                            ui.add_space(-3.0);
                            let sub = match &app_process {
                                Some(proc) => format!(
                                    "{} · {}",
                                    display_process_name(proc),
                                    if app_disabled {
                                        self.t_ref("tray.current_app.smoothing_off")
                                    } else {
                                        self.t_ref("tray.current_app.smoothing_on")
                                    }
                                ),
                                None => self.t("native.unknown"),
                            };
                            ui.label(RichText::new(sub).font(regular_font(11.0)).color(p.muted));
                        });
                    });
                    ui.add_space(6.0);
                    // App profile selector.
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(self.t("tray.current_app.profile"))
                                .font(regular_font(11.5))
                                .color(p.muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let mut opts: Vec<(String, String)> =
                                vec![(String::new(), self.t("tray.profile_default"))];
                            for prof in &settings.profiles {
                                opts.push((prof.id.clone(), prof.name.clone()));
                            }
                            opts.push((
                                PROFILE_DISABLED.to_owned(),
                                self.t("tray.profile_disabled"),
                            ));
                            let current_pid = app_process
                                .as_ref()
                                .and_then(|proc| settings.app_profile_entry(proc))
                                .map(|s| s.to_owned())
                                .unwrap_or_default();
                            let enabled = app_process.is_some();
                            if let Some(sel) = w::select(
                                ui,
                                &p,
                                "tray_app_profile",
                                &self.t("tray.profile_label"),
                                &current_pid,
                                &opts,
                                190.0,
                                enabled,
                            ) {
                                if let Some(proc) = app_process.clone() {
                                    self.patch(|s| {
                                        if sel.is_empty() {
                                            s.remove_app_profile(&proc);
                                        } else {
                                            s.set_app_profile(&proc, &sel);
                                        }
                                    });
                                    self.list_version = self.list_version.wrapping_add(1);
                                }
                            }
                        });
                    });
                });
                ui.add_space(10.0);

                // Master + autostart rows in one card.
                w::card(ui, &p, |ui| {
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        self.t_ref("tray.smooth_scrolling"),
                        None,
                        settings.enabled,
                        true,
                    ) {
                        self.patch(|s| s.enabled = v);
                    }
                    ui.add_space(2.0);
                    w::hsep(ui, &p);
                    ui.add_space(2.0);
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        self.t_ref("native.start_with_windows"),
                        None,
                        settings.start_with_os,
                        true,
                    ) {
                        self.set_autostart(v);
                    }
                });
                ui.add_space(10.0);

                let full = ui.available_width();
                let open_btn = egui::Button::new(
                    RichText::new(self.t("native.open_settings"))
                        .font(regular_font(13.5))
                        .color(p.on_accent),
                )
                .fill(p.accent)
                .corner_radius(9)
                .min_size(Vec2::new(full, 38.0));
                if ui.add(open_btn).clicked() {
                    self.switch_to_settings(&ctx);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let quit_btn = egui::Button::new(
                        RichText::new(self.t("native.quit"))
                            .font(regular_font(12.5))
                            .color(p.muted),
                    )
                    .fill(p.input)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(9)
                    .min_size(Vec2::new(84.0, 32.0));
                    if ui.add(quit_btn).clicked() {
                        self.request_quit(&ctx);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let rt = self.shared.lock().runtime.clone();
                        if rt.hook_ok {
                            w::pill(ui, self.t_ref("native.hook_ok"), p.green, p.green_soft);
                        } else if rt.hook_error.is_some() {
                            w::pill(ui, self.t_ref("native.hook_error"), p.red, p.red_soft);
                        } else {
                            // Pre-snapshot/default state: neither active nor a
                            // known failure; keep the tray consistent with the
                            // sidebar and About tab.
                            w::pill(ui, self.t_ref("native.hook_unknown"), p.muted, p.card_soft);
                        }
                    });
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(self.t("native.tray_hint"))
                        .font(regular_font(10.5))
                        .color(p.faint),
                );
            });
    }
}
