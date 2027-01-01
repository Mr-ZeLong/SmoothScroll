//! Behavior tab for the settings window.

use super::*;

impl SmoothApp {
    pub(crate) fn tab_behavior(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        let autostart_allowed = self.shared.lock().autostart_allowed;
        let last_autostart_error = self.last_autostart_error.clone();

        w::section_label(ui, &p, self.t_ref("tabs.behavior.title"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.auto_disable_windows_apps.title"),
                Some(self.t_ref("settings.auto_disable_windows_apps.desc")),
                settings.auto_disable_windows_apps,
                true,
            ) {
                self.patch(|s| s.auto_disable_windows_apps = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.force_enable_all.title"),
                Some(self.t_ref("settings.force_enable_all.desc")),
                settings.force_enable_all_apps,
                true,
            ) {
                self.patch(|s| s.force_enable_all_apps = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            {
                // Responsive row: side by side when it fits, stacked above the
                // combo at 900×600 with long translations (UI-7).
                let title = self.t("settings.reduce_motion.title");
                let desc = self.t("settings.reduce_motion.desc");
                let opts = [
                    (
                        RespectReduceMotion::Auto,
                        self.t("settings.reduce_motion.auto"),
                    ),
                    (
                        RespectReduceMotion::Always,
                        self.t("settings.reduce_motion.always"),
                    ),
                    (
                        RespectReduceMotion::Never,
                        self.t("settings.reduce_motion.never"),
                    ),
                ];
                if let Some(v) = w::select_row(
                    ui,
                    &p,
                    "reduce_motion",
                    &title,
                    Some(&desc),
                    &title,
                    &settings.respect_reduce_motion,
                    &opts,
                    190.0,
                    true,
                ) {
                    self.patch(|s| s.respect_reduce_motion = v);
                }
            }
            ui.add_space(2.0);
            let os = self.shared.lock().os_reduce_motion;
            w::tiny(
                ui,
                &p,
                self.t_ref(if os {
                    "native.os_reduce_motion_on"
                } else {
                    "native.os_reduce_motion_off"
                }),
            );
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, self.t_ref("settings.global_hotkey.title"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.global_hotkey.title"),
                Some(self.t_ref("settings.global_hotkey.desc")),
                settings.enable_global_hotkey,
                true,
            ) {
                self.patch(|s| s.enable_global_hotkey = v);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("settings.hotkey_accelerator.title"))
                        .font(regular_font(13.0))
                        .color(p.text),
                );
                let recording = self.hotkey_recording;
                let label = if recording {
                    self.t("native.hotkey_recording")
                } else {
                    let acc = settings.hotkey_accelerator.trim();
                    if acc.is_empty() {
                        self.t("native.hotkey_click")
                    } else {
                        acc.to_owned()
                    }
                };
                let fill = if recording { p.accent_soft } else { p.input };
                let btn = egui::Button::new(
                    RichText::new(label)
                        .font(regular_font(13.0))
                        .color(if recording { p.accent } else { p.text }),
                )
                .fill(fill)
                .stroke(Stroke::new(
                    1.0,
                    if recording { p.accent } else { p.border },
                ))
                .corner_radius(8)
                .min_size(Vec2::new(180.0, 32.0));
                let record_resp = ui.add_enabled(settings.enable_global_hotkey, btn);
                // Remember the button's screen rect so `logic` can cancel a
                // recording when the pointer is pressed anywhere else.
                self.hotkey_record_rect = Some(record_resp.rect);
                if crate::ui::logic::record_click_toggles(
                    record_resp.clicked(),
                    self.hotkey_ended_this_frame,
                ) {
                    // Any click toggle also drops keyboard focus so a later
                    // Space/Enter cannot re-trigger the button as a synthetic
                    // click while/after recording.
                    crate::ui::surrender_focused_widget(ui.ctx());
                    self.hotkey_recording = !recording;
                    self.hotkey_note = None;
                }
                if recording {
                    // While recording this button cancels the recording and
                    // keeps the existing accelerator; only the idle link below
                    // clears it. Using a distinct "Cancel" label avoids the
                    // misleading "Clear" that previously did not clear.
                    if w::secondary_button(ui, &p, self.t_ref("common.cancel"), true) {
                        self.hotkey_recording = false;
                        self.hotkey_ended_this_frame = true;
                        self.hotkey_note = None;
                        crate::ui::surrender_focused_widget(ui.ctx());
                    }
                } else if settings.enable_global_hotkey
                    && !settings.hotkey_accelerator.trim().is_empty()
                    && w::link_button(ui, &p, self.t_ref("native.hotkey_clear"))
                {
                    self.patch(|s| s.hotkey_accelerator.clear());
                }
            });
            if let Some(note) = &self.hotkey_note {
                ui.label(RichText::new(note).font(regular_font(11.5)).color(p.amber));
            }
            ui.label(
                RichText::new(self.t("native.hotkey_desc"))
                    .font(regular_font(11.5))
                    .color(p.muted),
            );
            let rt = self.shared.lock().runtime.clone();
            if let Some(err) = &rt.hotkey_error {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(self.tf("native.hotkey_error", &[("error", err.as_str())]))
                        .font(regular_font(11.5))
                        .color(p.red),
                );
            } else if settings.enable_global_hotkey && settings.hotkey_accelerator.trim().is_empty()
            {
                ui.label(
                    RichText::new(self.t("native.hotkey_none"))
                        .font(regular_font(11.5))
                        .color(p.amber),
                );
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, self.t_ref("section.behavior"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.start_with_os.title"),
                Some(self.t_ref("settings.start_with_os.desc")),
                settings.start_with_os,
                autostart_allowed,
            ) {
                self.set_autostart(v);
            }
            if !autostart_allowed {
                w::tiny(ui, &p, self.t_ref("native.autostart_default_only"));
            }
            if let Some(err) = &last_autostart_error {
                ui.label(RichText::new(err).font(regular_font(11.5)).color(p.red));
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.start_minimized.title"),
                Some(self.t_ref("settings.start_minimized.desc")),
                settings.start_minimized,
                true,
            ) {
                self.patch(|s| s.start_minimized = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("native.show_tray_state"),
                Some(self.t_ref("tray.quick_access")),
                settings.show_tray_icon_state,
                true,
            ) {
                self.patch(|s| s.show_tray_icon_state = v);
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, self.t_ref("section.theme"));
        w::card(ui, &p, |ui| {
            let themes = [Theme::System, Theme::Light, Theme::Dark];
            {
                let title = self.t("settings.theme.title");
                let desc = self.t("settings.theme.desc");
                let group = title.clone();
                let sel = themes
                    .iter()
                    .position(|t| *t == settings.theme)
                    .unwrap_or(0);
                const THEME_KEYS: [&str; 3] = [
                    "settings.theme.System",
                    "settings.theme.Light",
                    "settings.theme.Dark",
                ];
                let control_width = {
                    let labels = THEME_KEYS.map(|k| self.t_ref(k));
                    w::segmented_natural_width(ui, &labels)
                };
                w::label_control_row(ui, &p, &title, Some(&desc), 13.5, control_width, |ui| {
                    let labels = THEME_KEYS.map(|k| self.t_ref(k));
                    // The group is the visible "Theme" label so screen
                    // readers hear "Theme: Dark" instead of a bare "Dark".
                    if let Some(i) = w::segmented(ui, &p, &group, &labels, sel, true) {
                        self.patch(|s| s.theme = themes[i]);
                    }
                });
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            {
                let label = self.t("section.language");
                let desc = self.t("language.select_label");
                let opts: Vec<(String, String)> = crate::i18n::LOCALES
                    .iter()
                    .map(|loc| (loc.to_string(), self.i18n.language_name(loc)))
                    .collect();
                // Persisted tags can be non-canonical (`zh-CN`, `en-US`, `""`)
                // or unknown (`xx`); the UI renders the normalized locale, so
                // match the picker against the same canonical form (unknown ->
                // English) instead of showing "—" (UI-8).
                let cur = crate::i18n::normalize_locale(&settings.language);
                if let Some(sel) = w::select_row(
                    ui,
                    &p,
                    "language_select",
                    &label,
                    Some(&desc),
                    &desc,
                    &cur,
                    &opts,
                    190.0,
                    true,
                ) {
                    // `patch` applies the new language to the live I18n
                    // dictionary immediately (centralized locale sync).
                    self.patch(|s| s.language = sel);
                }
            }
        });
        ui.add_space(10.0);

        w::section_label(ui, &p, self.t_ref("native.modifier_passthrough"));
        w::card(ui, &p, |ui| {
            w::muted(ui, &p, self.t_ref("native.modifier_passthrough_desc"));
            ui.add_space(4.0);
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("native.ctrl_passthrough"),
                None,
                settings.modifier_passthrough.ctrl,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.ctrl = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("native.alt_passthrough"),
                None,
                settings.modifier_passthrough.alt,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.alt = v);
            }
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("native.clear_inertia"),
                None,
                settings.modifier_passthrough.clear_inertia_on_press,
                true,
            ) {
                self.patch(|s| s.modifier_passthrough.clear_inertia_on_press = v);
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            {
                // Label + 5-way segmented control. They stay on one row when
                // both fit (default 1040 en/zh); long translations (es/it/ru/
                // pt-BR, and de/fr/id) would overlap the rightmost "Ctrl + Alt"
                // segment at 900×600, so the label stacks above the segmented
                // control instead (UI-7).
                let title = self.t("settings.quick_scroll_modifier.title");
                let group = title.clone();
                let mods = [
                    QuickScrollModifier::None,
                    QuickScrollModifier::Ctrl,
                    QuickScrollModifier::Alt,
                    QuickScrollModifier::Shift,
                    QuickScrollModifier::CtrlAlt,
                ];
                let sel = mods
                    .iter()
                    .position(|m| *m == settings.quick_scroll_modifier)
                    .unwrap_or(0);
                const MOD_KEYS: [&str; 5] = [
                    "settings.quick_scroll_modifier.none",
                    "settings.quick_scroll_modifier.ctrl",
                    "settings.quick_scroll_modifier.alt",
                    "settings.quick_scroll_modifier.shift",
                    "settings.quick_scroll_modifier.ctrl_alt",
                ];
                let control_width = {
                    let labels = MOD_KEYS.map(|k| self.t_ref(k));
                    w::segmented_natural_width(ui, &labels)
                };
                w::label_control_row(ui, &p, &title, None, 13.0, control_width, |ui| {
                    // Borrowed inside this closure: the labels borrow `self`
                    // only for the `segmented` call, before `self.patch` below.
                    let labels = MOD_KEYS.map(|k| self.t_ref(k));
                    if let Some(i) = w::segmented(ui, &p, &group, &labels, sel, true) {
                        self.patch(|s| s.quick_scroll_modifier = mods[i]);
                    }
                });
            }
            let mut qm = settings.quick_scroll_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.i18n,
                self.t_ref("settings.quick_scroll_mult.title"),
                self.t_ref("settings.quick_scroll_mult.desc"),
                &mut qm,
                1.0..=5.0,
                0.1,
                "×",
                1,
                2.5,
                settings.quick_scroll_modifier != QuickScrollModifier::None,
            ) {
                self.patch(|s| s.quick_scroll_multiplier = qm);
            }
            let mut pm = settings.precise_scroll_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.i18n,
                self.t_ref("settings.precise_scroll_mult.title"),
                self.t_ref("settings.precise_scroll_mult.desc"),
                &mut pm,
                0.1..=1.0,
                0.05,
                "×",
                2,
                0.35,
                true,
            ) {
                self.patch(|s| s.precise_scroll_multiplier = pm);
            }
            w::tiny(ui, &p, self.t_ref("native.precision_alt_hint"));
        });
        ui.add_space(12.0);
        // Wrap the three action buttons at the 900x600 minimum width instead
        // of clipping the rightmost button.
        ui.horizontal_wrapped(|ui| {
            if w::secondary_button(ui, &p, self.t_ref("backup.title"), true) {
                self.open_backup();
            }
            if w::secondary_button(ui, &p, self.t_ref("native.replay_onboarding"), true) {
                self.onboarding = Some(super::super::dialogs::OnboardingState::replay());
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
    }
}
