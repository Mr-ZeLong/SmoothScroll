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
        egui::Window::new(self.t("backup.title"))
            .collapsible(false)
            .resizable(true)
            .default_width(600.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(560.0);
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
                                if w::danger_button(
                                    ui,
                                    &p,
                                    self.t_ref("backup.reset_and_unlock"),
                                    true,
                                ) {
                                    unlock_reset = true;
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
                w::section_label(ui, &p, self.t_ref("backup.export"));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.path_input)
                            .desired_width(400.0)
                            .font(regular_font(12.0)),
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
                    ui.add(
                        egui::TextEdit::singleline(&mut st.import_path)
                            .hint_text(
                                self.t("native.export_ok")
                                    .split("{{")
                                    .next()
                                    .unwrap_or("path")
                                    .trim()
                                    .to_owned(),
                            )
                            .desired_width(400.0)
                            .font(regular_font(12.0)),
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
        if open_folder {
            let dir = self.shared.lock().config_dir.clone();
            let _ = platform::open_folder(&dir);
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
            let res = (|| -> Result<(), String> {
                if crate::config::is_live_config_target(&path, &config_dir) {
                    return Err(
                        "refusing to overwrite a live config/state file; choose a backup path"
                            .to_owned(),
                    );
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
            self.backup = Some(st);
        }
    }
}
