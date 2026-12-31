//! Devices tab for the settings window.

use super::*;
use crate::ui::logic::{
    cached_input_devices, input_devices_refreshing, refresh_input_devices, BG_REFRESH_REPAINT,
};

impl SmoothApp {
    pub(crate) fn tab_devices(&mut self, ui: &mut Ui) {
        let p = self.p;
        let settings = self.settings();
        // Input devices are enumerated off the frame thread (TTL ~10 s); keep
        // asking for a short repaint until the first snapshot lands.
        let devices = cached_input_devices(Instant::now());
        let refreshing = input_devices_refreshing();
        if refreshing {
            ui.ctx().request_repaint_after(BG_REFRESH_REPAINT);
        }
        w::section_label(ui, &p, self.t_ref("section.touchpad"));
        w::card(ui, &p, |ui| {
            if let Some(v) = w::toggle_row(
                ui,
                &p,
                self.t_ref("settings.touchpad.enable.title"),
                Some(self.t_ref("settings.touchpad.enable.desc")),
                settings.touchpad_smoothing_enabled,
                true,
            ) {
                self.patch(|s| s.touchpad_smoothing_enabled = v);
            }
            let mut mult = settings.touchpad_pixel_multiplier;
            if w::slider_row(
                ui,
                &p,
                &self.i18n,
                self.t_ref("settings.touchpad.pixel_multiplier.title"),
                self.t_ref("settings.touchpad.pixel_multiplier.desc"),
                &mut mult,
                0.25..=3.0,
                0.05,
                "×",
                2,
                1.0,
                settings.touchpad_smoothing_enabled,
            ) {
                self.patch(|s| s.touchpad_pixel_multiplier = mult);
            }
        });
        ui.add_space(10.0);
        w::section_label(ui, &p, self.t_ref("section.device_profiles"));
        w::muted(ui, &p, self.t_ref("device_profiles.description"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if w::link_button(
                ui,
                &p,
                &format!("↻ {}", self.t_ref("device_profiles.refresh")),
            ) {
                // Force a background re-enumeration; the current list stays
                // visible until the worker publishes the new snapshot.
                refresh_input_devices(Instant::now());
                ui.ctx().request_repaint_after(BG_REFRESH_REPAINT);
            }
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    self.t_ref("native.detected_source"),
                    devices.len()
                ))
                .font(regular_font(11.5))
                .color(p.muted),
            );
        });
        ui.add_space(6.0);
        if devices.is_empty() {
            w::card(ui, &p, |ui| {
                // The first background enumeration publishes an empty list for
                // a few hundred ms; show the loading hint for that window and
                // only report "no devices" once the worker has finished (an
                // empty result or a failed/panicked worker leaves `refreshing`
                // false, so the empty message and repaint both stop).
                w::muted(
                    ui,
                    &p,
                    self.t_ref(if refreshing {
                        "device_profiles.loading"
                    } else {
                        "device_profiles.empty"
                    }),
                );
            });
            return;
        }
        for dev in devices.iter() {
            let lookup_key = dev.id.clone();
            let existing = settings
                .device_profiles
                .iter()
                .find(|d| d.device_key.eq_ignore_ascii_case(&lookup_key))
                .cloned();
            // Lowercase once per device per frame instead of twice (F6).
            let lower_name = dev.name.to_ascii_lowercase();
            let is_touchpad = lower_name.contains("touchpad") || lower_name.contains("precision");
            w::card(ui, &p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&dev.name).font(bold_font(13.5)).color(p.text));
                    w::pill(ui, &dev.transport, p.muted, p.card_soft);
                    if is_touchpad {
                        w::pill(
                            ui,
                            self.t_ref("settings.touchpad.source.Touchpad"),
                            p.accent,
                            p.accent_soft,
                        );
                    } else {
                        w::pill(
                            ui,
                            self.t_ref("settings.touchpad.source.Wheel"),
                            p.muted,
                            p.card_soft,
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if existing.is_some() {
                            if w::link_button(
                                ui,
                                &p,
                                &self
                                    .t("device_profiles.remove_aria")
                                    .replace("{{name}}", &dev.name),
                            ) {
                                self.patch(|s| {
                                    s.device_profiles
                                        .retain(|d| !d.device_key.eq_ignore_ascii_case(&lookup_key))
                                });
                            }
                        }
                    });
                });
                w::tiny(ui, &p, &dev.id);
                ui.add_space(4.0);
                let cur_mode = match existing.as_ref().and_then(|d| d.enabled) {
                    None => 0usize,
                    Some(true) => 1,
                    Some(false) => 2,
                };
                let mode_labels = [
                    self.t_ref("device_profiles.mode_default"),
                    self.t_ref("device_profiles.mode_enabled"),
                    self.t_ref("device_profiles.mode_disabled"),
                ];
                // Group name includes the device so screen readers announce
                // "Smoothing mode for <device>: ..." instead of a bare option.
                let mode_group = self.tf("device_profiles.mode_aria", &[("name", &dev.name)]);
                if let Some(i) = w::segmented(ui, &p, &mode_group, &mode_labels, cur_mode, true) {
                    let enabled = match i {
                        0 => None,
                        1 => Some(true),
                        _ => Some(false),
                    };
                    self.patch(|s| {
                        upsert_device(s, &lookup_key, &dev.name, |d| d.enabled = enabled)
                    });
                }
                let ov_enabled =
                    existing.is_some() && existing.as_ref().and_then(|d| d.enabled) != Some(false);
                if existing.is_some() {
                    ui.add_space(4.0);
                    let mut step = existing
                        .as_ref()
                        .and_then(|d| d.step_size_px)
                        .unwrap_or(settings.step_size_px);
                    let step_custom = existing.as_ref().and_then(|d| d.step_size_px).is_some();
                    // "Inherit global" is the absence of an override (`None`),
                    // not a pinned snapshot of the current global value: only
                    // show the hint while inheriting and offer an explicit
                    // reset-to-inherit link once a custom value is set.
                    let step_desc = if step_custom {
                        ""
                    } else {
                        self.t_ref("device_profiles.inherit")
                    };
                    if w::slider_row(
                        ui,
                        &p,
                        &self.i18n,
                        self.t_ref("device_profiles.step_size"),
                        step_desc,
                        &mut step,
                        10.0..=500.0,
                        1.0,
                        " px",
                        0,
                        settings.step_size_px,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.step_size_px = Some(step)
                            })
                        });
                    }
                    if step_custom {
                        let label =
                            self.tf("device_profiles.reset_step_aria", &[("name", &dev.name)]);
                        if w::link_button(ui, &p, &label) {
                            self.patch(|s| {
                                upsert_device(s, &lookup_key, &dev.name, |d| d.step_size_px = None)
                            });
                        }
                    }
                    let mut speed = existing
                        .as_ref()
                        .and_then(|d| d.speed_multiplier)
                        .unwrap_or(1.0);
                    let speed_custom = existing.as_ref().and_then(|d| d.speed_multiplier).is_some();
                    let speed_desc = if speed_custom {
                        ""
                    } else {
                        self.t_ref("device_profiles.inherit")
                    };
                    if w::slider_row(
                        ui,
                        &p,
                        &self.i18n,
                        self.t_ref("device_profiles.speed_mult"),
                        speed_desc,
                        &mut speed,
                        0.25..=3.0,
                        0.05,
                        "×",
                        2,
                        1.0,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.speed_multiplier = Some(speed)
                            })
                        });
                    }
                    if speed_custom {
                        let label =
                            self.tf("device_profiles.reset_speed_aria", &[("name", &dev.name)]);
                        if w::link_button(ui, &p, &label) {
                            self.patch(|s| {
                                upsert_device(s, &lookup_key, &dev.name, |d| {
                                    d.speed_multiplier = None
                                })
                            });
                        }
                    }
                    let rev_custom = existing
                        .as_ref()
                        .and_then(|d| d.reverse_wheel_direction)
                        .is_some();
                    let rev = existing
                        .as_ref()
                        .and_then(|d| d.reverse_wheel_direction)
                        .unwrap_or(settings.reverse_wheel_direction);
                    if let Some(v) = w::toggle_row(
                        ui,
                        &p,
                        self.t_ref("device_profiles.reverse_dir"),
                        None,
                        rev,
                        ov_enabled,
                    ) {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.reverse_wheel_direction = Some(v)
                            })
                        });
                    }
                    if rev_custom
                        && w::link_button(ui, &p, self.t_ref("device_profiles.reset_field"))
                    {
                        self.patch(|s| {
                            upsert_device(s, &lookup_key, &dev.name, |d| {
                                d.reverse_wheel_direction = None
                            })
                        });
                    }
                }
            });
            ui.add_space(8.0);
        }
    }
}
