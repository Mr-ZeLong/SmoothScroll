//! Excluded-apps dialog (apps ignored by SmoothScroll).

use super::*;
use crate::ui::logic::{force_refresh_running_apps, running_apps_frame, BG_REFRESH_REPAINT};
use eframe::egui::Key;
use std::time::Instant;

impl SmoothApp {
    pub(crate) fn dialog_excluded(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.excluded_add.take() else {
            return;
        };
        let p = self.p;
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
        let mut add: Option<String> = None;
        let mut cancel = false;
        let mut refresh = false;
        let title = self.t("excluded.dialog.title");
        w::modal_dialog(
            ctx,
            &p,
            "smoothscroll_excluded_modal",
            &title,
            460.0,
            |ui| {
                w::muted(ui, &p, self.t_ref("excluded.dialog.desc"));
                ui.add_space(8.0);
                let mut query_enter = false;
                ui.horizontal(|ui| {
                    let hint = self.t("excluded.dialog.filter");
                    let aria = self.t("native.a11y_filter_apps");
                    let query_resp =
                        w::text_input(ui, &mut st.query, &hint, &aria, None, 340.0, None);
                    if query_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        query_enter = true;
                    }
                    if w::link_button(ui, &p, self.t_ref("apppicker.refresh")) {
                        refresh = true;
                    }
                });
                ui.add_space(4.0);
                let q = st.query.trim().to_ascii_lowercase();
                let mut shown = 0usize;
                let mut first_match: Option<String> = None;
                ScrollArea::vertical()
                    .max_height(170.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for app in st.running.iter() {
                            // Only build the lowercased haystack when filtering
                            // (empty query lists everything); avoids per-app
                            // allocations on every frame (F6).
                            if !q.is_empty() {
                                let hay = format!("{} {}", app.display_name, app.process_name)
                                    .to_ascii_lowercase();
                                if !hay.contains(&q) {
                                    continue;
                                }
                            }
                            shown += 1;
                            if first_match.is_none() {
                                first_match = Some(canonical_process_key(&app.process_name));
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
                        if picker.show_loading {
                            w::muted(ui, &p, self.t_ref("excluded.dialog.scanning"));
                        } else if shown == 0 {
                            w::muted(ui, &p, self.t_ref("excluded.dialog.no_match"));
                        }
                    });
                ui.add_space(6.0);
                let mut manual_enter = false;
                ui.horizontal(|ui| {
                    let hint = self.t("excluded.dialog.manual");
                    let aria = self.t("native.process_name");
                    let manual_resp =
                        w::text_input(ui, &mut st.manual, &hint, &aria, None, 280.0, None);
                    if manual_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        manual_enter = true;
                    }
                    if w::primary_button(
                        ui,
                        &p,
                        self.t_ref("excluded.dialog.manual_button"),
                        !st.manual.trim().is_empty(),
                    ) {
                        add = Some(canonical_process_key(&st.manual));
                    }
                });
                // Enter in the manual field adds the typed process; Enter in
                // the search field adds the only matching running app.
                if manual_enter && !st.manual.trim().is_empty() {
                    add = Some(canonical_process_key(&st.manual));
                } else if query_enter && st.manual.trim().is_empty() && shown == 1 {
                    if let Some(app) = first_match {
                        add = Some(app);
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if w::secondary_button(ui, &p, self.t_ref("excluded.dialog.cancel"), true) {
                        cancel = true;
                    }
                });
            },
        );
        if refresh {
            // Force a background re-enumeration instead of blocking the frame
            // thread: the current snapshot stays visible while the worker reloads
            // (stale-while-refresh) and the dialog repaints until it publishes.
            st.running = force_refresh_running_apps(Instant::now());
            ctx.request_repaint_after(BG_REFRESH_REPAINT);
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
            // Duplicate entries are a no-op: only report success when a new
            // exclusion was actually added.
            let changed = self.patch(|s| {
                if !s
                    .excluded_apps
                    .iter()
                    .any(|a| canonical_process_key(a) == key)
                {
                    s.excluded_apps.push(format!("{key}.exe"));
                }
            });
            if changed {
                // Deferred until the debounced save commits; under write-lock the
                // entry stays pending behind the explicit locked error (P2-11).
                // Keyed so a delayed toast uses the language active at commit.
                let display = format!("{key}.exe");
                self.toast_after_save_tf("excluded.added", &[("name", display.as_str())]);
            }
        } else {
            self.excluded_add = Some(st);
        }
    }
}
