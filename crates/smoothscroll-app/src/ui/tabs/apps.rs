//! Apps tab for the settings window.

use super::*;
use crate::ui::logic::cached_monitors;

impl SmoothApp {
    pub(crate) fn tab_apps(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();

        w::section_label(ui, &p, self.t_ref("section.profiles"));
        w::muted(ui, &p, self.t_ref("profiles.description"));
        ui.add_space(6.0);
        if settings.profiles.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, self.t_ref("profiles.empty"));
            });
        } else {
            for profile in settings.profiles.clone() {
                let assigned_apps = settings
                    .app_profiles
                    .values()
                    .filter(|v| **v == profile.id)
                    .count()
                    + settings
                        .app_monitor_profiles
                        .iter()
                        .filter(|b| b.profile_id == profile.id)
                        .count()
                    + settings
                        .monitor_profiles
                        .iter()
                        .filter(|m| m.profile_id == profile.id)
                        .count();
                w::card(ui, &p, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&profile.name)
                                    .font(bold_font(14.0))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} px · {} ms · v{} · a{} · {}",
                                    profile.step_size_px as i32,
                                    profile.animation_time_ms as i32,
                                    profile.max_velocity as i32,
                                    profile.acceleration_max as i32,
                                    mode_label(
                                        &profile.easing_mode,
                                        &profile.motion_options,
                                        &self.i18n
                                    )
                                ))
                                .font(regular_font(11.0))
                                .color(p.muted),
                            );
                            if assigned_apps > 0 {
                                w::pill(
                                    ui,
                                    &self.tf(
                                        "profiles.assigned_to_plural",
                                        &[("count", &assigned_apps.to_string())],
                                    ),
                                    p.accent,
                                    p.accent_soft,
                                );
                            } else {
                                w::tiny(ui, &p, self.t_ref("profiles.unassigned"));
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if w::danger_button(ui, &p, self.t_ref("native.remove"), true) {
                                let in_use =
                                    settings.app_profiles.values().any(|v| v == &profile.id)
                                        || settings
                                            .app_monitor_profiles
                                            .iter()
                                            .any(|b| b.profile_id == profile.id)
                                        || settings
                                            .monitor_profiles
                                            .iter()
                                            .any(|m| m.profile_id == profile.id);
                                if in_use {
                                    let msg = self
                                        .t_ref("errors.profile_in_use")
                                        .replace("{{count}}", &assigned_apps.to_string());
                                    self.push_toast(msg, ToastKind::Error);
                                } else {
                                    self.confirm = Some(ConfirmState {
                                        title: self
                                            .t_ref("profiles.delete_confirm")
                                            .replace("{{name}}", &profile.name),
                                        body: self.t("profiles.delete_confirm_desc"),
                                        confirm_label: self.t("profiles.delete"),
                                        danger: true,
                                        action: ConfirmAction::DeleteProfile(profile.id.clone()),
                                    });
                                }
                            }
                            if w::secondary_button(ui, &p, self.t_ref("native.edit"), true) {
                                self.profile_editor = Some(ProfileEditorState::new(
                                    &settings,
                                    profile.id.clone(),
                                    Some(&profile),
                                ));
                            }
                        });
                    });
                });
                ui.add_space(8.0);
            }
        }
        ui.add_space(2.0);
        if w::primary_button(
            ui,
            &p,
            &format!("+ {}", self.t_ref("profiles.create")),
            true,
        ) {
            self.new_profile_seq = self.new_profile_seq.wrapping_add(1);
            let id = format!(
                "profile-{}-{}",
                SmoothApp::now_unix_ms(),
                self.new_profile_seq
            );
            self.profile_editor = Some(ProfileEditorState::new(&settings, id, None));
        }
        ui.add_space(14.0);

        // Monitor profiles.
        w::section_label(ui, &p, self.t_ref("section.monitor_profiles"));
        w::muted(ui, &p, self.t_ref("monitor_profiles.description"));
        ui.add_space(6.0);
        // Shared 5 s cache (also used by the Assign dialog): no display
        // enumeration on every frame.
        let monitors = cached_monitors(Instant::now());
        let mon_list: Vec<(String, String)> = monitors
            .iter()
            .map(|m| {
                (
                    m.device_name.clone(),
                    if m.friendly_name.trim().is_empty() {
                        m.device_name.clone()
                    } else {
                        m.friendly_name.clone()
                    },
                )
            })
            .collect();
        if mon_list.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, self.t_ref("native.no_devices"));
            });
        }
        for (device, friendly) in &mon_list {
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(friendly).font(bold_font(13.0)).color(p.text));
                        w::tiny(ui, &p, device);
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current = settings
                            .monitor_profiles
                            .iter()
                            .find(|m| m.device_name.eq_ignore_ascii_case(device))
                            .map(|m| m.profile_id.clone())
                            .unwrap_or_default();
                        let mut opts: Vec<(String, String)> =
                            vec![(String::new(), self.t("monitor_profiles.global_default"))];
                        for prof in &settings.profiles {
                            opts.push((prof.id.clone(), prof.name.clone()));
                        }
                        if let Some(sel) = w::select(
                            ui,
                            &p,
                            &format!("monitor_{device}"),
                            &current,
                            &opts,
                            200.0,
                            true,
                        ) {
                            self.patch(|s| {
                                s.monitor_profiles
                                    .retain(|m| !m.device_name.eq_ignore_ascii_case(device));
                                if !sel.is_empty() {
                                    s.monitor_profiles.push(
                                        smoothscroll_core::settings::MonitorProfile {
                                            device_name: device.clone(),
                                            friendly_name: friendly.clone(),
                                            profile_id: sel,
                                        },
                                    );
                                }
                            });
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        ui.add_space(10.0);

        // Per-app assignments.
        w::section_label(ui, &p, self.t_ref("section.app_profiles"));
        w::muted(ui, &p, self.t_ref("app_profiles.description"));
        ui.add_space(6.0);
        let mut bindings: Vec<(String, String, String)> = Vec::new();
        for (proc, pid) in &settings.app_profiles {
            bindings.push((proc.clone(), String::new(), pid.clone()));
        }
        for b in &settings.app_monitor_profiles {
            bindings.push((
                b.process_name.clone(),
                b.device_name.clone(),
                b.profile_id.clone(),
            ));
        }
        if bindings.is_empty() {
            w::card(ui, &p, |ui| {
                w::muted(ui, &p, self.t_ref("app_profiles.empty"));
            });
        }
        for (proc, monitor, pid) in bindings {
            let profile_name = if pid == PROFILE_DISABLED {
                self.t("tray.profile_disabled")
            } else {
                settings
                    .profiles
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| self.t("app_profiles.unknown_profile"))
            };
            let mon_label = if monitor.is_empty() {
                self.t("native.all_monitors")
            } else {
                settings
                    .monitor_profiles
                    .iter()
                    .find(|m| m.device_name.eq_ignore_ascii_case(&monitor))
                    .map(|m| m.friendly_name.clone())
                    .unwrap_or_else(|| monitor.clone())
            };
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(display_process_name(&proc))
                                .font(bold_font(13.0))
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!("{} · {}", mon_label, profile_name))
                                .font(regular_font(11.5))
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::danger_button(ui, &p, self.t_ref("native.remove"), true) {
                            self.patch(|s| {
                                if monitor.is_empty() {
                                    s.remove_app_profile(&proc);
                                } else {
                                    s.remove_app_monitor_profile(&proc, &monitor);
                                }
                            });
                        }
                        if w::secondary_button(ui, &p, self.t_ref("native.edit"), true) {
                            self.assign = Some(AssignState::new(
                                &settings,
                                None,
                                Some((
                                    proc.clone(),
                                    if monitor.is_empty() {
                                        ALL_MONITORS.to_owned()
                                    } else {
                                        monitor.clone()
                                    },
                                )),
                            ));
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
        ui.add_space(2.0);
        if w::primary_button(
            ui,
            &p,
            &format!("+ {}", self.t_ref("app_profiles.assign")),
            true,
        ) {
            let current = self
                .shared
                .lock()
                .current_app
                .as_ref()
                .map(|a| a.process_name.clone());
            self.assign = Some(AssignState::new(&settings, current.as_deref(), None));
        }
        ui.add_space(14.0);

        // Vertical-to-horizontal app list.
        w::section_label(ui, &p, self.t_ref("native.vertical_to_horizontal"));
        w::card(ui, &p, |ui| {
            w::muted(ui, &p, self.t_ref("native.vertical_to_horizontal_desc"));
            ui.add_space(4.0);
            let mut remove: Option<String> = None;
            for app in &settings.vertical_to_horizontal_apps {
                ui.horizontal(|ui| {
                    w::pill(ui, &display_process_name(app), p.text, p.card_soft);
                    if w::link_button(ui, &p, "×") {
                        remove = Some(app.clone());
                    }
                });
            }
            if let Some(app) = remove {
                self.patch(|s| s.vertical_to_horizontal_apps.retain(|a| a != &app));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let hint = self.t("native.manual_name");
                ui.add(
                    egui::TextEdit::singleline(&mut self.vertical_query)
                        .hint_text(hint)
                        .desired_width(240.0),
                );
                if w::secondary_button(
                    ui,
                    &p,
                    self.t_ref("common.add"),
                    !self.vertical_query.trim().is_empty(),
                ) {
                    let key = format!("{}.exe", canonical_process_key(&self.vertical_query));
                    self.vertical_query.clear();
                    if canonical_process_key(&key) != ".exe" {
                        self.patch(|s| {
                            if !s
                                .vertical_to_horizontal_apps
                                .iter()
                                .any(|a| canonical_process_key(a) == canonical_process_key(&key))
                            {
                                s.vertical_to_horizontal_apps.push(key);
                            }
                        });
                    }
                }
            });
        });
        ui.add_space(14.0);

        // Legacy excluded apps.
        w::section_label(ui, &p, self.t_ref("native.apps_excluded"));
        w::card(ui, &p, |ui| {
            if settings.excluded_apps.is_empty() {
                w::muted(ui, &p, self.t_ref("excluded.empty"));
            } else {
                for app in &settings.excluded_apps {
                    ui.horizontal(|ui| {
                        w::pill(ui, &display_process_name(app), p.text, p.card_soft);
                        if w::link_button(ui, &p, "×") {
                            let a = app.clone();
                            self.patch(|s| {
                                s.excluded_apps.retain(|x| {
                                    canonical_process_key(x) != canonical_process_key(&a)
                                })
                            });
                        }
                    });
                }
            }
            ui.add_space(4.0);
            if w::secondary_button(ui, &p, &format!("+ {}", self.t_ref("excluded.add")), true) {
                self.excluded_add = Some(ExcludedState::new());
            }
        });
    }
}
