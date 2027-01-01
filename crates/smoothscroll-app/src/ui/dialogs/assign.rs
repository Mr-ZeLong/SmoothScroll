//! Assign dialog for per-app / per-monitor profile overrides.

use super::*;
use crate::ui::logic::{
    cached_monitors, force_refresh_running_apps, running_apps_frame, BG_REFRESH_REPAINT,
};
use eframe::egui::Key;
use std::time::Instant;

impl SmoothApp {
    pub(crate) fn dialog_assign(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.assign.take() else {
            return;
        };
        let p = self.p;
        let settings = self.settings();
        // Running apps come from the shared background cache: refresh the visible
        // snapshot each frame (stale-while-refresh when a new load is due) and ask
        // for a short repaint only while a worker is in flight. Once the worker
        // publishes — even an empty/failed result — the repaint loop stops.
        let (running, refreshing) = running_apps_frame(Instant::now());
        let picker = running_apps_picker(running.is_empty(), refreshing);
        st.running = running;
        if picker.request_repaint {
            ctx.request_repaint_after(BG_REFRESH_REPAINT);
        }
        let mut apply = false;
        let mut cancel = false;
        let mut refresh = false;
        let mut new_profile = false;
        let title = self.t("native.assign_app");
        w::modal_dialog(ctx, &p, "smoothscroll_assign_modal", &title, 520.0, |ui| {
            w::muted(ui, &p, self.t_ref("native.assign_app_desc"));
            ui.add_space(8.0);

            w::section_label(ui, &p, self.t_ref("native.profile"));
            let mut opts: Vec<(String, String)> =
                vec![(PROFILE_DISABLED.to_owned(), self.t("tray.profile_disabled"))];
            for profile in &settings.profiles {
                opts.push((profile.id.clone(), profile.name.clone()));
            }
            let profile_aria = self.t("native.profile");
            if let Some(sel) = w::select(
                ui,
                &p,
                "assign_profile",
                &profile_aria,
                &st.profile_id,
                &opts,
                260.0,
                true,
            ) {
                st.profile_id = sel;
            }
            if settings.profiles.is_empty() {
                ui.add_space(2.0);
                if w::link_button(ui, &p, &format!("+ {}", self.t_ref("profiles.create"))) {
                    new_profile = true;
                }
            }
            ui.add_space(8.0);

            w::section_label(ui, &p, self.t_ref("native.monitor"));
            let mut mon_opts: Vec<(String, String)> =
                vec![(String::new(), self.t("native.all_monitors"))];
            for m in &settings.monitor_profiles {
                let label = if m.friendly_name.trim().is_empty() {
                    m.device_name.clone()
                } else {
                    m.friendly_name.clone()
                };
                mon_opts.push((m.device_name.clone(), label));
            }
            for m in cached_monitors(Instant::now()).iter() {
                if !mon_opts
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case(&m.device_name))
                {
                    mon_opts.push((
                        m.device_name.clone(),
                        if m.friendly_name.trim().is_empty() {
                            m.device_name.clone()
                        } else {
                            m.friendly_name.clone()
                        },
                    ));
                }
            }
            if let Some(sel) = w::select(
                ui,
                &p,
                "assign_monitor",
                &self.t("native.monitor"),
                &st.monitor,
                &mon_opts,
                300.0,
                true,
            ) {
                st.monitor = sel;
            }
            ui.add_space(8.0);

            w::section_label(ui, &p, self.t_ref("native.pick_running"));
            let mut query_enter = false;
            ui.horizontal(|ui| {
                let hint = self.t("native.search");
                let aria = self.t("native.a11y_search_running");
                let query_resp = w::text_input(ui, &mut st.query, &hint, &aria, None, 360.0, None);
                if query_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    query_enter = true;
                }
                if w::link_button(ui, &p, self.t_ref("apppicker.refresh")) {
                    refresh = true;
                }
            });
            ui.add_space(4.0);
            let q = st.query.trim().to_ascii_lowercase();
            let mut picked: Option<String> = None;
            let mut shown = 0usize;
            let mut first_match: Option<String> = None;
            ScrollArea::vertical()
                .max_height(150.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for app in st.running.iter() {
                        // Filtering is only needed while a query is typed; avoid
                        // allocating the lowercased haystack for every running
                        // app on every frame when the search box is empty (F6).
                        if !q.is_empty() {
                            let hay = format!("{} {}", app.display_name, app.process_name)
                                .to_ascii_lowercase();
                            if !hay.contains(&q) {
                                continue;
                            }
                        }
                        shown += 1;
                        if first_match.is_none() {
                            first_match = Some(app.process_name.clone());
                        }
                        let selected = canonical_process_key(&st.process_name)
                            == canonical_process_key(&app.process_name);
                        let label = if app.display_name.trim().is_empty()
                            || app.display_name.eq_ignore_ascii_case(&app.process_name)
                        {
                            app.process_name.clone()
                        } else {
                            format!("{}  ·  {}", app.display_name, app.process_name)
                        };
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .font(regular_font(12.5))
                                .color(if selected { p.on_accent } else { p.text }),
                        )
                        .fill(if selected { p.accent } else { p.input })
                        .corner_radius(7)
                        .min_size(Vec2::new(ui.available_width(), 28.0));
                        if ui.add(btn).clicked() {
                            picked = Some(display_process_name(&app.process_name));
                        }
                    }
                    if picker.show_loading {
                        w::muted(ui, &p, self.t_ref("apppicker.loading"));
                    } else if shown == 0 {
                        w::muted(ui, &p, self.t_ref("apppicker.empty"));
                    }
                });
            if let Some(app) = picked {
                st.process_name = app;
                st.manual.clear();
            }
            ui.add_space(6.0);
            let mut manual_enter = false;
            ui.horizontal(|ui| {
                let hint = self.t("native.manual_name");
                let aria = self.t("native.process_name");
                let manual_resp =
                    w::text_input(ui, &mut st.manual, &hint, &aria, None, 260.0, None);
                if manual_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    manual_enter = true;
                }
                w::muted(ui, &p, self.t_ref("native.process_name"));
            });
            if query_enter
                && st.manual.trim().is_empty()
                && st.process_name.trim().is_empty()
                && shown == 1
            {
                if let Some(app) = first_match {
                    st.process_name = display_process_name(&app);
                }
            }
            if !st.manual.trim().is_empty() {
                st.process_name = display_process_name(&st.manual);
            } else if !st.process_name.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        self.t_ref("native.process_name"),
                        display_process_name(&st.process_name)
                    ))
                    .font(bold_font(12.0))
                    .color(p.accent),
                );
            }
            if let Some(err) = &st.error {
                ui.add_space(4.0);
                ui.label(RichText::new(err).font(regular_font(12.0)).color(p.red));
            }
            ui.add_space(10.0);
            let mut enter_apply = false;
            ui.horizontal(|ui| {
                if w::secondary_button(ui, &p, self.t_ref("common.cancel"), true) {
                    cancel = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = !st.process_name.trim().is_empty()
                        && (st.profile_id == PROFILE_DISABLED
                            || settings.profiles.iter().any(|p| p.id == st.profile_id));
                    if w::primary_button(ui, &p, self.t_ref("native.apply"), enabled) {
                        apply = true;
                    }
                    if enabled && (manual_enter || query_enter) {
                        enter_apply = true;
                    }
                });
            });
            if enter_apply {
                apply = true;
            }
        });
        if refresh {
            // Force a background re-enumeration instead of blocking the frame
            // thread: the current snapshot stays visible while the worker reloads
            // (stale-while-refresh) and the dialog repaints until it publishes.
            st.running = force_refresh_running_apps(Instant::now());
            ctx.request_repaint_after(BG_REFRESH_REPAINT);
        }
        if new_profile {
            self.tab = Tab::Apps;
            let id = format!("profile-{}", SmoothApp::now_unix_ms());
            self.profile_editor = Some(ProfileEditorState::new(&self.settings(), id, None));
            // Keep the Assign dialog's state (chosen process/monitor/search)
            // so it reopens unchanged when the profile editor closes.
            self.assign = Some(st);
            return;
        }
        if cancel {
            return;
        }
        if apply {
            let process = st.process_name.clone();
            let monitor = st.monitor.clone();
            let profile_id = st.profile_id.clone();
            let original = st.original.clone();
            let mut err: Option<String> = None;
            let invalid_msg = self.t("errors.app_profile_assign_failed");
            let _changed = self.patch(|s| {
                if profile_id != PROFILE_DISABLED && !s.profiles.iter().any(|p| p.id == profile_id)
                {
                    err = Some(invalid_msg.clone());
                    return;
                }
                // Editing an existing binding: if the apply changes the app or
                // the monitor scope, remove the old binding first so a moved
                // binding cannot stay active alongside the new one (e.g.
                // monitor A -> monitor B, or monitor A -> all monitors, where
                // the stale A override would otherwise keep winning on A).
                if let Some((orig_process, orig_monitor)) = &original {
                    let same_app =
                        canonical_process_key(orig_process) == canonical_process_key(&process);
                    let same_scope = orig_monitor.eq_ignore_ascii_case(&monitor);
                    if !(same_app && same_scope) {
                        if orig_monitor.is_empty() {
                            s.remove_app_profile(orig_process);
                        } else {
                            s.remove_app_monitor_profile(orig_process, orig_monitor);
                        }
                    }
                }
                if !monitor.is_empty() {
                    // Keep the first existing binding for this app + monitor so
                    // the core setter updates it in place (preserving fields
                    // this UI does not own, including unknown/forward-compatible
                    // `extra` data); only drop duplicate entries for the same
                    // canonical key.
                    let mut kept = false;
                    s.app_monitor_profiles.retain(|b| {
                        let same = canonical_process_key(&b.process_name)
                            == canonical_process_key(&process)
                            && b.device_name.eq_ignore_ascii_case(&monitor);
                        if same {
                            if kept {
                                false
                            } else {
                                kept = true;
                                true
                            }
                        } else {
                            true
                        }
                    });
                    let friendly = s
                        .monitor_profiles
                        .iter()
                        .find(|m| m.device_name.eq_ignore_ascii_case(&monitor))
                        .map(|m| m.friendly_name.clone())
                        .unwrap_or_default();
                    smoothscroll_core::routing::set_app_monitor_profile(
                        s,
                        &process,
                        &monitor,
                        &friendly,
                        &profile_id,
                    );
                } else {
                    s.set_app_profile(&process, &profile_id);
                }
            });
            if let Some(e) = err {
                st.error = Some(e);
                self.assign = Some(st);
            } else {
                // Applied (including a no-op re-apply of an unchanged binding,
                // which `patch` reports as "unchanged" but is not an error).
                let name = display_process_name(&process);
                let profile_name = if profile_id == PROFILE_DISABLED {
                    self.t("tray.profile_disabled")
                } else {
                    settings
                        .profiles
                        .iter()
                        .find(|p| p.id == profile_id)
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| profile_id.clone())
                };
                // Deferred until the debounced save commits (or immediately in
                // `--ui-only` previews); a write-locked/failed save never shows
                // "assigned" (P2-11).
                // Keyed so a delayed toast uses the language active at commit.
                self.toast_after_save_tf(
                    "app_profiles.assigned",
                    &[("name", name.as_str()), ("profile", profile_name.as_str())],
                );
            }
        } else {
            self.assign = Some(st);
        }
    }
}
