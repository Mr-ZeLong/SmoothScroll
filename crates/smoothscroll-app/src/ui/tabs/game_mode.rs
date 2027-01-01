//! Game mode tab for the settings window.

use super::*;
use crate::ui::logic::{cached_running_apps, running_apps_refreshing, BG_REFRESH_REPAINT};

impl SmoothApp {
    pub(crate) fn tab_game_mode(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        // Running apps are enumerated off the frame thread (TTL ~10 s); keep
        // asking for a short repaint until the first snapshot lands.
        let running_apps = cached_running_apps(Instant::now());
        let refreshing = running_apps_refreshing();
        if refreshing {
            ui.ctx().request_repaint_after(BG_REFRESH_REPAINT);
        }
        let current = self
            .shared
            .lock()
            .current_app
            .as_ref()
            .map(|a| canonical_process_key(&a.process_name));
        let current_is_game = current.as_ref().is_some_and(|c| {
            settings
                .game_mode_known_apps
                .iter()
                .any(|g| canonical_process_key(g) == *c)
        });
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("game_mode.auto_disable"),
                Some(self.t_ref("tabs.gamemode.description")),
                settings.game_mode_enabled,
                true,
            ) {
                self.patch(|s| s.game_mode_enabled = v);
            }
            ui.add_space(6.0);
            w::hsep(ui, &p);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(self.t("game_mode.status_label"))
                        .font(regular_font(12.5))
                        .color(p.muted),
                );
                if settings.game_mode_enabled && current_is_game {
                    w::status_pill(ui, &p, true, self.t_ref("game_mode.status_active"));
                } else {
                    w::status_pill(ui, &p, false, self.t_ref("game_mode.status_inactive"));
                }
                if let Some(app) = self.shared.lock().current_app.clone() {
                    ui.label(
                        RichText::new(app.process_name)
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                }
            });
        });
        ui.add_space(12.0);
        w::section_label(ui, &p, self.t_ref("game_mode.known_games"));
        w::card(ui, &p, |ui| {
            let known = &settings.game_mode_known_apps;
            let mut remove: Option<String> = None;
            ScrollArea::vertical()
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for game in known {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(display_process_name(game))
                                    .font(regular_font(12.5))
                                    .color(p.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let name = display_process_name(game);
                                let remove_aria =
                                    self.tf("layout.remove_game_aria", &[("name", name.as_str())]);
                                if w::icon_link_button(ui, &p, "×", &remove_aria) {
                                    remove = Some(game.clone());
                                }
                            });
                        });
                        ui.add_space(2.0);
                    }
                });
            if let Some(game) = remove {
                self.patch(|s| s.game_mode_known_apps.retain(|g| g != &game));
            }
            ui.add_space(4.0);
            w::hsep(ui, &p);
            ui.add_space(4.0);
            let game_hint = self.t("game_mode.search_placeholder");
            let search_aria = self.t("native.a11y_search_games");
            let width = ui.available_width() - 80.0;
            let search_resp = w::text_input(
                ui,
                &mut self.game_query,
                &game_hint,
                &search_aria,
                None,
                width,
                None,
            );
            // The empty-state hint says "Type the .exe name and press Enter":
            // single-line `TextEdit` surrenders focus on Enter, so act on that
            // frame exactly like the explicit "+ Add" button (UI-9).
            let enter_pressed = search_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(4.0);
            let q = self.game_query.trim().to_ascii_lowercase();
            let mut add: Option<String> = None;
            let mut shown = 0usize;
            if !q.is_empty() {
                for app in running_apps.iter() {
                    let hay =
                        format!("{} {}", app.display_name, app.process_name).to_ascii_lowercase();
                    if hay.contains(&q)
                        && !known.iter().any(|g| {
                            canonical_process_key(g) == canonical_process_key(&app.process_name)
                        })
                        && shown < 6
                    {
                        shown += 1;
                        let label = format!("+ {}", display_process_name(&app.process_name));
                        if w::link_button(ui, &p, &label) {
                            add = Some(app.process_name.clone());
                        }
                    }
                }
            }
            if w::secondary_button(
                ui,
                &p,
                &format!("+ {}", self.t_ref("common.add")),
                !q.is_empty(),
            ) {
                // Resolve a running app's display name to its real
                // `process_name`; otherwise normalize the typed name to a
                // lowercase `.exe` key (UI-9).
                add = resolve_game_query(&self.game_query, &running_apps);
            }
            if !q.is_empty() && shown == 0 {
                if running_apps.is_empty() && refreshing {
                    w::tiny(ui, &p, self.t_ref("game_mode.loading"));
                } else {
                    w::tiny(ui, &p, self.t_ref("game_mode.empty_state"));
                }
            }
            if add.is_none() && enter_pressed {
                add = resolve_game_query(&self.game_query, &running_apps);
            }
            if let Some(app) = add {
                let base = canonical_process_key(&app);
                self.game_query.clear();
                if !base.is_empty() {
                    let key = format!("{base}.exe");
                    self.patch(|s| {
                        if !s
                            .game_mode_known_apps
                            .iter()
                            .any(|g| canonical_process_key(g) == canonical_process_key(&key))
                        {
                            s.game_mode_known_apps.push(key);
                        }
                    });
                }
            }
            if q.is_empty() {
                // On the first open the running-app list is still being
                // enumerated off the frame thread; show the loading hint while
                // nothing is published yet instead of the "no match" hint.
                if running_apps.is_empty() && refreshing {
                    w::tiny(ui, &p, self.t_ref("game_mode.loading"));
                } else {
                    w::tiny(ui, &p, self.t_ref("game_mode.empty_state"));
                }
            }
        });
    }
}

/// Resolve the Game mode search-box text into the process key to add to the
/// known-games list.
///
/// * A query that names a running app — exact display name / process name, or
///   a substring matching exactly one distinct executable — maps to that
///   app's real `process_name`, so typing a display name such as
///   "Hollow Knight" adds `hollowknight.exe` instead of an unmatchable
///   `hollow knight.exe`.
/// * Anything else is treated as an executable name: trimmed, lowercased,
///   basename only, with `.exe` appended when missing. Interior spaces are
///   kept because Windows executable names may legally contain them.
/// * Empty / whitespace-only queries resolve to `None`; ambiguous substring
///   matches (several different running executables) fall back to the literal
///   normalized query instead of guessing.
fn resolve_game_query(query: &str, running: &[platform::RunningApp]) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = canonical_process_key(trimmed);
    if key.is_empty() {
        return None;
    }
    let needle = trimmed.to_lowercase();
    let exact = running.iter().find(|app| {
        let display = app.display_name.trim().to_lowercase();
        let proc = app.process_name.trim().to_lowercase();
        let proc_key = canonical_process_key(&app.process_name);
        proc_key == key || proc == needle || (!display.is_empty() && display == key)
    });
    if let Some(app) = exact {
        return Some(display_process_name(&app.process_name));
    }
    let mut unique: Option<&str> = None;
    for app in running {
        let display = app.display_name.trim().to_lowercase();
        let proc = app.process_name.trim().to_lowercase();
        if display.contains(&needle) || proc.contains(&needle) {
            let proc_key = canonical_process_key(&app.process_name);
            if proc_key.is_empty() {
                continue;
            }
            match unique {
                None => unique = Some(app.process_name.as_str()),
                Some(prev) if canonical_process_key(prev) != proc_key => {
                    // Ambiguous: several different executables match.
                    return Some(format!("{key}.exe"));
                }
                Some(_) => {}
            }
        }
    }
    match unique {
        Some(proc) => Some(display_process_name(proc)),
        None => Some(format!("{key}.exe")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(process: &str, display: &str) -> platform::RunningApp {
        platform::RunningApp {
            pid: 1,
            process_name: process.to_owned(),
            display_name: display.to_owned(),
            exe_path: String::new(),
            title: String::new(),
        }
    }

    /// UI-9: typing a running app's display name must add its real executable
    /// name instead of a space-containing name that can never match.
    #[test]
    fn game_query_resolves_running_display_name_to_process_name() {
        let apps = vec![
            running("hollowknight.exe", "Hollow Knight"),
            running("notepad.exe", "Notepad"),
        ];
        assert_eq!(
            resolve_game_query("Hollow Knight", &apps).as_deref(),
            Some("hollowknight.exe")
        );
        // With or without `.exe`, any case.
        assert_eq!(
            resolve_game_query("hollow knight.exe", &apps).as_deref(),
            Some("hollowknight.exe")
        );
        assert_eq!(
            resolve_game_query("  HOLLOWKNIGHT.EXE ", &apps).as_deref(),
            Some("hollowknight.exe")
        );
        assert_eq!(
            resolve_game_query("Notepad", &apps).as_deref(),
            Some("notepad.exe")
        );
        // A unique substring match also maps to the running app.
        assert_eq!(
            resolve_game_query("hollow", &apps).as_deref(),
            Some("hollowknight.exe")
        );
        assert_eq!(
            resolve_game_query("notep", &apps).as_deref(),
            Some("notepad.exe")
        );
    }

    /// UI-9: names with no running match are normalized like executable names
    /// (trim, lowercase, basename, `.exe` appended, interior spaces kept).
    #[test]
    fn game_query_normalizes_unknown_names_to_exe_keys() {
        let apps = vec![running("hollowknight.exe", "Hollow Knight")];
        assert_eq!(
            resolve_game_query("Hollow Knight", &[]).as_deref(),
            Some("hollow knight.exe"),
            "no running match: the literal exe name keeps its spaces"
        );
        assert_eq!(
            resolve_game_query("  Hades.EXE ", &apps).as_deref(),
            Some("hades.exe")
        );
        assert_eq!(
            resolve_game_query("Hades", &apps).as_deref(),
            Some("hades.exe")
        );
        assert_eq!(
            resolve_game_query(r"C:\Games\My Game.exe", &[]).as_deref(),
            Some("my game.exe")
        );
        assert_eq!(
            resolve_game_query("C:\\Games\\", &[]),
            None,
            "a bare directory has no executable name"
        );
        assert_eq!(resolve_game_query("", &apps), None);
        assert_eq!(resolve_game_query("   ", &apps), None);
    }

    /// UI-9: an ambiguous substring must not silently pick one of several
    /// different executables; duplicate entries of the same process are not
    /// ambiguous.
    #[test]
    fn game_query_ambiguous_match_falls_back_to_literal() {
        let apps = vec![
            running("hollowknight.exe", "Hollow Knight"),
            running("hollowzero.exe", "Hollow Zero"),
        ];
        assert_eq!(
            resolve_game_query("hollow", &apps).as_deref(),
            Some("hollow.exe")
        );
        let same_process_twice = vec![
            running("notepad.exe", "Notepad"),
            running("notepad.exe", "Notepad"),
        ];
        assert_eq!(
            resolve_game_query("notep", &same_process_twice).as_deref(),
            Some("notepad.exe")
        );
    }

    /// UI-9: single-line `TextEdit` reports `lost_focus()` + `Key::Enter` on
    /// the Enter frame, which is the condition the Game mode search box uses.
    #[test]
    fn enter_on_search_text_input_triggers_add_condition() {
        use eframe::egui::{Event, Key, Modifiers};
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 120.0));
        let mut text = String::from("Hades");
        let mut id = None;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = w::text_input(ui, &mut text, "hint", "aria", None, 240.0, None);
                    id = Some(resp.id);
                });
            },
        );
        out.drop_without_applying_deltas();
        let id = id.expect("text input id");
        ctx.memory_mut(|m| m.request_focus(id));
        // Focus pass: the field is focused and no Enter is pressed.
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = w::text_input(ui, &mut text, "hint", "aria", None, 240.0, None);
                    assert_eq!(resp.id, id);
                    assert!(!resp.lost_focus(), "focus pass must not report lost focus");
                });
            },
        );
        out.drop_without_applying_deltas();
        assert_eq!(ctx.memory(|m| m.focused()), Some(id));
        // Enter pass: `lost_focus() && key_pressed(Enter)` holds.
        let mut triggered = false;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = w::text_input(ui, &mut text, "hint", "aria", None, 240.0, None);
                    assert_eq!(resp.id, id);
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        triggered = true;
                    }
                });
            },
        );
        out.drop_without_applying_deltas();
        assert!(
            triggered,
            "Enter on the focused search field must add the game"
        );
    }
}
