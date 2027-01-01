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
            // Borrow the profile list from the per-frame settings snapshot
            // instead of cloning every profile (with its Strings/extra map) on
            // each frame; only the clicked row clones its id when needed (F6).
            for profile in &settings.profiles {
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
                                        assigned_to_key(assigned_apps, self.i18n.locale()),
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
                            let delete_aria =
                                self.tf("profiles.delete_aria", &[("name", &profile.name)]);
                            if w::danger_button_aria(
                                ui,
                                &p,
                                self.t_ref("native.remove"),
                                &delete_aria,
                                true,
                            ) {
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
                                        .t_ref(profile_in_use_key(
                                            assigned_apps,
                                            self.i18n.locale(),
                                        ))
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
                            let edit_aria =
                                self.tf("profiles.edit_aria", &[("name", &profile.name)]);
                            if w::secondary_button_aria(
                                ui,
                                &p,
                                self.t_ref("native.edit"),
                                &edit_aria,
                                true,
                            ) {
                                self.profile_editor = Some(ProfileEditorState::new(
                                    &settings,
                                    profile.id.clone(),
                                    Some(profile),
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
                        let aria = self.tf(
                            "monitor_profiles.select_profile_aria",
                            &[("name", friendly)],
                        );
                        if let Some(sel) = w::select(
                            ui,
                            &p,
                            &format!("monitor_{device}"),
                            &aria,
                            &current,
                            &opts,
                            200.0,
                            true,
                        ) {
                            self.patch(|s| {
                                // Reuse the existing binding (if any) as the base
                                // so fields this UI does not edit — including
                                // forward-compatible unknown fields preserved by
                                // core — survive an edit of the selected profile.
                                let existing = s
                                    .monitor_profiles
                                    .iter()
                                    .find(|m| m.device_name.eq_ignore_ascii_case(device))
                                    .cloned();
                                s.monitor_profiles
                                    .retain(|m| !m.device_name.eq_ignore_ascii_case(device));
                                if !sel.is_empty() {
                                    let mut binding = existing.unwrap_or_default();
                                    binding.device_name = device.clone();
                                    binding.friendly_name = friendly.clone();
                                    binding.profile_id = sel;
                                    s.monitor_profiles.push(binding);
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
                        let remove_aria = self.tf(
                            "app_profiles.remove_aria",
                            &[("name", &display_process_name(&proc))],
                        );
                        if w::danger_button_aria(
                            ui,
                            &p,
                            self.t_ref("native.remove"),
                            &remove_aria,
                            true,
                        ) {
                            self.patch(|s| {
                                if monitor.is_empty() {
                                    s.remove_app_profile(&proc);
                                } else {
                                    s.remove_app_monitor_profile(&proc, &monitor);
                                }
                            });
                        }
                        let edit_aria = self.tf(
                            "profiles.edit_aria",
                            &[("name", &display_process_name(&proc))],
                        );
                        if w::secondary_button_aria(
                            ui,
                            &p,
                            self.t_ref("native.edit"),
                            &edit_aria,
                            true,
                        ) {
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
                    let name = display_process_name(app);
                    w::pill(ui, &name, p.text, p.card_soft);
                    let remove_aria = self.tf("excluded.remove_aria", &[("name", name.as_str())]);
                    if w::icon_link_button(ui, &p, "×", &remove_aria) {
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
                let aria = self.t("native.process_name");
                w::text_input(
                    ui,
                    &mut self.vertical_query,
                    &hint,
                    &aria,
                    None,
                    240.0,
                    None,
                );
                if w::secondary_button(
                    ui,
                    &p,
                    self.t_ref("common.add"),
                    !self.vertical_query.trim().is_empty(),
                ) {
                    let base = canonical_process_key(&self.vertical_query);
                    self.vertical_query.clear();
                    if !base.is_empty() {
                        let key = format!("{base}.exe");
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
                        let name = display_process_name(app);
                        let remove_aria =
                            self.tf("excluded.remove_aria", &[("name", name.as_str())]);
                        if w::icon_link_button(ui, &p, "×", &remove_aria) {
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

/// Singular/plural locale key selection. The bundled locales use the
/// English-style plural rule (singular for exactly one, plural for zero and
/// 2+); the seven locales without inflection map both keys to the same text.
fn plural_key(
    count: usize,
    locale: &str,
    singular: &'static str,
    few: &'static str,
    plural: &'static str,
) -> &'static str {
    if locale == "ru" {
        let m10 = count % 10;
        let m100 = count % 100;
        if m10 == 1 && m100 != 11 {
            singular
        } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
            few
        } else {
            plural
        }
    } else if count == 1 {
        singular
    } else {
        plural
    }
}

/// Key for the "Assigned to {{count}} app(s)" profile pill.
fn assigned_to_key(count: usize, locale: &str) -> &'static str {
    plural_key(
        count,
        locale,
        "profiles.assigned_to",
        "profiles.assigned_to_few",
        "profiles.assigned_to_plural",
    )
}

/// Key for the "Cannot delete: profile is assigned to {{count}} app(s)" toast.
fn profile_in_use_key(count: usize, locale: &str) -> &'static str {
    plural_key(
        count,
        locale,
        "errors.profile_in_use",
        "errors.profile_in_use_few",
        "errors.profile_in_use_plural",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::I18n;

    #[test]
    fn plural_key_uses_singular_only_for_one() {
        for loc in ["en", "zh", "de", "es"] {
            assert_eq!(assigned_to_key(1, loc), "profiles.assigned_to");
            assert_eq!(assigned_to_key(0, loc), "profiles.assigned_to_plural");
            assert_eq!(assigned_to_key(2, loc), "profiles.assigned_to_plural");
            assert_eq!(assigned_to_key(12, loc), "profiles.assigned_to_plural");
            assert_eq!(profile_in_use_key(1, loc), "errors.profile_in_use");
            assert_eq!(profile_in_use_key(0, loc), "errors.profile_in_use_plural");
            assert_eq!(profile_in_use_key(2, loc), "errors.profile_in_use_plural");
            assert_eq!(profile_in_use_key(12, loc), "errors.profile_in_use_plural");
        }
    }

    /// Russian has three plural forms: 1/21/31 (one), 2-4/22-24 (few),
    /// 0/5-20/11-14 (many).
    #[test]
    fn russian_plural_uses_three_forms() {
        for (n, assigned, in_use) in [
            (1, "profiles.assigned_to", "errors.profile_in_use"),
            (21, "profiles.assigned_to", "errors.profile_in_use"),
            (2, "profiles.assigned_to_few", "errors.profile_in_use_few"),
            (4, "profiles.assigned_to_few", "errors.profile_in_use_few"),
            (22, "profiles.assigned_to_few", "errors.profile_in_use_few"),
            (
                0,
                "profiles.assigned_to_plural",
                "errors.profile_in_use_plural",
            ),
            (
                5,
                "profiles.assigned_to_plural",
                "errors.profile_in_use_plural",
            ),
            (
                11,
                "profiles.assigned_to_plural",
                "errors.profile_in_use_plural",
            ),
            (
                12,
                "profiles.assigned_to_plural",
                "errors.profile_in_use_plural",
            ),
            (
                25,
                "profiles.assigned_to_plural",
                "errors.profile_in_use_plural",
            ),
        ] {
            assert_eq!(assigned_to_key(n, "ru"), assigned, "ru count {n}");
            assert_eq!(profile_in_use_key(n, "ru"), in_use, "ru count {n}");
        }
    }

    #[test]
    fn plural_keys_resolve_and_inflect_in_every_locale() {
        // Every locale has both keys and the `{{count}}` placeholder; the
        // inflecting locales (en/fr/de/hi/pt-BR/es/ru) differ between them.
        let inflecting = ["en", "fr", "de", "hi", "pt-BR", "es", "ru"];
        for &locale in crate::i18n::LOCALES {
            let i18n = I18n::new(locale);
            let one = i18n.tf(assigned_to_key(1, locale), &[("count", "1")]);
            let many = i18n.tf(assigned_to_key(3, locale), &[("count", "3")]);
            assert!(!one.contains("{{count}}"), "{locale}: {one}");
            assert!(!many.contains("{{count}}"), "{locale}: {many}");
            assert_ne!(
                one,
                assigned_to_key(1, locale),
                "{locale}: key fell through"
            );
            assert_ne!(
                many,
                assigned_to_key(3, locale),
                "{locale}: key fell through"
            );
            let one_in_use = i18n.tf(profile_in_use_key(1, locale), &[("count", "1")]);
            let many_in_use = i18n.tf(profile_in_use_key(3, locale), &[("count", "3")]);
            assert!(!one_in_use.contains("{{count}}"), "{locale}: {one_in_use}");
            assert!(
                !many_in_use.contains("{{count}}"),
                "{locale}: {many_in_use}"
            );
            if inflecting.contains(&locale) {
                assert_ne!(one, many, "{locale}: singular/plural keys identical");
                assert_ne!(
                    one_in_use, many_in_use,
                    "{locale}: singular/plural keys identical"
                );
            }
        }
        let en = I18n::new("en");
        assert_eq!(
            en.tf(assigned_to_key(1, "en"), &[("count", "1")]),
            "Assigned to 1 app"
        );
        assert_eq!(
            en.tf(assigned_to_key(2, "en"), &[("count", "2")]),
            "Assigned to 2 apps"
        );
        assert_eq!(
            en.tf(profile_in_use_key(1, "en"), &[("count", "1")]),
            "Cannot delete: profile is assigned to 1 app"
        );
        assert_eq!(
            en.tf(profile_in_use_key(2, "en"), &[("count", "2")]),
            "Cannot delete: profile is assigned to 2 apps"
        );
        // Russian few vs many texts are distinct.
        let ru = I18n::new("ru");
        let few = ru.tf(assigned_to_key(2, "ru"), &[("count", "2")]);
        let many = ru.tf(assigned_to_key(5, "ru"), &[("count", "5")]);
        assert_ne!(few, many);
        assert!(few.contains('2') && many.contains('5'));
    }
}
