//! Backup export/import dialog.
//!
//! Export (mkdir + atomic write + fsync), import parsing and unlock/reset writes
//! run on the background persistence worker (P2-5); the dialog stays responsive
//! with its action buttons disabled and a busy hint while a job is in flight.
//! Results arrive asynchronously via `ui/sync.rs` (`finish_export`,
//! `finish_import`, `finish_unlock_keep`) and update this dialog's status line /
//! open the confirmation modal / close the dialog on success.

use super::*;
use eframe::egui::Key;

impl SmoothApp {
    pub(crate) fn dialog_backup(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.backup.take() else {
            return;
        };
        let p = self.p;
        let export_busy = self.export_busy;
        let import_busy = self.import_busy;
        let unlock_busy = self.unlock_in_flight;
        let any_busy = export_busy || import_busy || unlock_busy;
        let mut export = false;
        let mut import = false;
        let mut close = false;
        let mut unlock_keep = false;
        let mut unlock_reset = false;
        let write_lock = self.shared.lock().write_lock.clone();
        let mut open_folder = false;
        let title = self.t("backup.title");
        w::modal_dialog(ctx, &p, "smoothscroll_backup_modal", &title, 560.0, |ui| {
            w::muted(ui, &p, self.t_ref("backup.description"));
            if any_busy {
                ui.add_space(4.0);
                // Generic busy hint while a background job is running (no new
                // i18n keys: reuse the existing localized "loading" string; the
                // busy action's own button also shows an ellipsis).
                w::tiny(ui, &p, self.t_ref("common.loading_settings"));
            }
            ui.add_space(8.0);
            if let Some(lock) = &write_lock {
                Frame::new()
                    .fill(p.red_soft)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(self.t("backup.write_locked_title"))
                                .font(bold_font(13.5))
                                .color(p.red),
                        );
                        let body = match lock.kind {
                            crate::config::WriteLockKind::NewerSchema => {
                                self.t("native.write_locked_newer")
                            }
                            crate::config::WriteLockKind::Corrupt => {
                                self.t("native.write_locked_corrupt")
                            }
                        };
                        ui.label(RichText::new(body).font(regular_font(12.0)).color(p.text));
                        if let Some(backup) = &lock.backup {
                            ui.label(
                                RichText::new(self.tf(
                                    "backup.write_locked_backup",
                                    &[("path", backup.to_string_lossy().as_ref())],
                                ))
                                .font(regular_font(11.5))
                                .color(p.muted),
                            );
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if w::secondary_button(
                                ui,
                                &p,
                                self.t_ref("backup.unlock_keep_current"),
                                !unlock_busy,
                            ) {
                                unlock_keep = true;
                            }
                            if w::danger_button(
                                ui,
                                &p,
                                self.t_ref("backup.reset_and_unlock"),
                                !unlock_busy,
                            ) {
                                unlock_reset = true;
                            }
                        });
                    });
                ui.add_space(8.0);
            }
            w::section_label(ui, &p, self.t_ref("backup.export"));
            let mut export_enter = false;
            ui.horizontal(|ui| {
                let aria = self.t("native.a11y_export_path");
                let export_resp = w::text_input(
                    ui,
                    &mut st.path_input,
                    "",
                    &aria,
                    None,
                    400.0,
                    Some(regular_font(12.0)),
                );
                if export_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    export_enter = true;
                }
                let export_label = if export_busy {
                    format!("{}…", self.t_ref("backup.export"))
                } else {
                    self.t_ref("backup.export").to_owned()
                };
                if w::primary_button(
                    ui,
                    &p,
                    &export_label,
                    !st.path_input.trim().is_empty() && !any_busy,
                ) {
                    export = true;
                }
            });
            if export_enter && !st.path_input.trim().is_empty() && !any_busy {
                export = true;
            }
            ui.add_space(8.0);
            w::section_label(ui, &p, self.t_ref("backup.import"));
            let mut import_enter = false;
            ui.horizontal(|ui| {
                let hint = self.t("native.import_hint");
                let aria = self.t("native.a11y_import_path");
                let import_resp = w::text_input(
                    ui,
                    &mut st.import_path,
                    &hint,
                    &aria,
                    None,
                    400.0,
                    Some(regular_font(12.0)),
                );
                if import_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    import_enter = true;
                }
                let import_label = if import_busy {
                    format!("{}…", self.t_ref("backup.import"))
                } else {
                    self.t_ref("backup.import").to_owned()
                };
                let can_import =
                    !st.import_path.trim().is_empty() && write_lock.is_none() && !any_busy;
                if w::secondary_button(ui, &p, &import_label, can_import) {
                    import = true;
                }
                if import_enter && can_import {
                    import = true;
                }
            });
            if write_lock.is_some() {
                w::tiny(ui, &p, self.t_ref("backup.import_disabled_write_locked"));
            }
            if let Some((ok, msg)) = &st.status {
                ui.add_space(6.0);
                ui.label(RichText::new(msg).font(regular_font(12.0)).color(if *ok {
                    p.green
                } else {
                    p.red
                }));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if w::link_button(ui, &p, self.t_ref("native.logs")) {
                    open_folder = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if w::secondary_button(ui, &p, self.t_ref("common.close"), true) {
                        close = true;
                    }
                });
            });
        });
        // Editing either path invalidates the previous export/import message so
        // a stale "Settings exported to <old path>" cannot sit next to a new
        // path. Actions below may set a fresh status for the new paths.
        if (st.path_input.clone(), st.import_path.clone()) != st.seen_paths {
            st.status = None;
        }
        if open_folder {
            // Same target as the About tab's Logs button.
            let dir = self.shared.lock().config_dir.join("logs");
            if platform::open_folder(&dir).is_err() {
                self.push_toast(self.t("errors.open_logs_failed"), ToastKind::Error);
            }
        }
        if unlock_keep {
            // Runs on the background worker; the dialog stays open (busy,
            // buttons disabled) and closes when the success event applies, or
            // shows the error status if the lock is busy / the write failed.
            self.unlock_keep_current();
        }
        if unlock_reset {
            self.confirm = Some(ConfirmState {
                title: self.t("backup.reset_and_unlock"),
                body: self.t("backup.reset_confirm_prompt"),
                confirm_label: self.t("backup.reset_confirm_action"),
                danger: true,
                action: ConfirmAction::UnlockReset,
            });
            // Preserve the backup dialog's typed paths/status underneath the
            // confirmation modal instead of dropping its state on this early
            // return (cancelling the confirm returns to the same dialog).
            st.seen_paths = (st.path_input.clone(), st.import_path.clone());
            self.backup = Some(st);
            return;
        }
        if export {
            let path = PathBuf::from(st.path_input.trim());
            let config_dir = self.shared.lock().config_dir.clone();
            // The live-target guard is a pure path check; keep it synchronous so
            // an invalid target never spawns a worker job. The mkdir + atomic
            // write + fsync run on the worker.
            if crate::config::is_live_config_target(&path, &config_dir) {
                let err = self.t("native.export_live_target");
                let msg = self.tf("native.export_fail", &[("error", &err)]);
                st.status = Some((false, msg.clone()));
                self.push_toast(msg, ToastKind::Error);
            } else {
                let settings = (*self.settings()).clone();
                self.start_export(path, settings);
            }
        }
        if import {
            let path = PathBuf::from(st.import_path.trim());
            // Fast frame-thread pre-check (regular file, <= 2 MiB) so a wrong or
            // huge path is rejected before spawning; the worker re-validates and
            // parses the file off the frame thread (P2-5).
            match crate::ui::logic::validate_backup_import_path(&path) {
                Ok(()) => self.start_import_parse(path),
                Err(err) => {
                    let msg = self.tf("native.import_fail", &[("error", &err)]);
                    st.status = Some((false, msg.clone()));
                    self.push_toast(msg, ToastKind::Error);
                }
            }
        }
        if close {
            // dropped (self.backup is already None)
        } else {
            st.seen_paths = (st.path_input.clone(), st.import_path.clone());
            self.backup = Some(st);
        }
    }
}
