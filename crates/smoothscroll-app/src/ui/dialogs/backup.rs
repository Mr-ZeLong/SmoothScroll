//! Backup export/import dialog.

use super::*;

impl SmoothApp {
    pub(crate) fn dialog_backup(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.backup.take() else {
            return;
        };
        let p = self.p;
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
                                true,
                            ) {
                                unlock_keep = true;
                            }
                            if w::danger_button(ui, &p, self.t_ref("backup.reset_and_unlock"), true)
                            {
                                unlock_reset = true;
                            }
                        });
                    });
                ui.add_space(8.0);
            }
            w::section_label(ui, &p, self.t_ref("backup.export"));
            ui.horizontal(|ui| {
                let aria = self.t("native.a11y_export_path");
                w::text_input(
                    ui,
                    &mut st.path_input,
                    "",
                    &aria,
                    None,
                    400.0,
                    Some(regular_font(12.0)),
                );
                if w::primary_button(
                    ui,
                    &p,
                    self.t_ref("backup.export"),
                    !st.path_input.trim().is_empty(),
                ) {
                    export = true;
                }
            });
            ui.add_space(8.0);
            w::section_label(ui, &p, self.t_ref("backup.import"));
            ui.horizontal(|ui| {
                let hint = self.t("native.import_hint");
                let aria = self.t("native.a11y_import_path");
                w::text_input(
                    ui,
                    &mut st.import_path,
                    &hint,
                    &aria,
                    None,
                    400.0,
                    Some(regular_font(12.0)),
                );
                let can_import = !st.import_path.trim().is_empty() && write_lock.is_none();
                if w::secondary_button(ui, &p, self.t_ref("backup.import"), can_import) {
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
            self.unlock_keep_current();
            return;
        }
        if unlock_reset {
            self.confirm = Some(ConfirmState {
                title: self.t("backup.reset_and_unlock"),
                body: self.t("backup.reset_confirm_prompt"),
                confirm_label: self.t("backup.reset_confirm_action"),
                danger: true,
                action: ConfirmAction::UnlockReset,
            });
            return;
        }
        if export {
            let path = PathBuf::from(st.path_input.trim());
            let settings = self.settings();
            let config_dir = self.shared.lock().config_dir.clone();
            let live_target_msg = self.t("native.export_live_target");
            let res = (|| -> Result<(), String> {
                if crate::config::is_live_config_target(&path, &config_dir) {
                    return Err(live_target_msg.clone());
                }
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                }
                crate::config::save_settings(&path, &settings).map_err(|e| e.to_string())
            })();
            match res {
                Ok(()) => {
                    let msg = self.tf(
                        "native.export_ok",
                        &[("path", path.to_string_lossy().as_ref())],
                    );
                    st.status = Some((true, msg.clone()));
                    st.import_path = path.to_string_lossy().into_owned();
                    self.push_toast(msg, ToastKind::Ok);
                }
                Err(err) => {
                    let msg = self.tf("native.export_fail", &[("error", &err)]);
                    st.status = Some((false, msg.clone()));
                    self.push_toast(msg, ToastKind::Error);
                }
            }
        }
        if import {
            let path = PathBuf::from(st.import_path.trim());
            match crate::config::parse_imported_settings(&path) {
                Ok(_) => {
                    let body = self.t("backup.confirm_import");
                    self.confirm = Some(ConfirmState {
                        title: self.t("backup.import"),
                        body,
                        confirm_label: self.t("native.confirm"),
                        danger: false,
                        action: ConfirmAction::ImportBackup(path),
                    });
                }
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
