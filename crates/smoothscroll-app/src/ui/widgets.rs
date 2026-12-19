//! Small themed widget helpers shared by the settings tabs, tray panel and
//! dialogs. Uses egui primitives with our palette so every screen stays
//! visually consistent and no external icon/emoji font is needed.

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, Sense, Stroke,
    Ui, Vec2,
};

use super::theme::{bold_font, regular_font, Palette};

pub fn subheading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(bold_font(15.5)).color(p.text));
}

pub fn body(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(regular_font(13.0)).color(p.text));
}

pub fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(regular_font(12.0)).color(p.muted));
}

pub fn tiny(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(regular_font(11.0)).color(p.faint));
}

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(text.to_uppercase())
            .font(bold_font(10.5))
            .color(p.faint),
    );
    ui.add_space(1.0);
}

pub fn card<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(bold_font(10.5)).color(fg));
        });
}

/// Status pill with a colored dot. `on` selects the green/accent vs red tone.
pub fn status_pill(ui: &mut Ui, p: &Palette, on: bool, text: &str) {
    let (fg, bg) = if on {
        (p.green, p.green_soft)
    } else {
        (p.red, p.red_soft)
    };
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, fg);
                ui.label(RichText::new(text).font(bold_font(10.5)).color(fg));
            });
        });
}

pub fn primary_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(
        RichText::new(text)
            .font(regular_font(13.5))
            .color(p.on_accent),
    )
    .fill(p.accent)
    .corner_radius(9)
    .min_size(Vec2::new(0.0, 34.0));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn secondary_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(13.0)).color(p.text))
        .fill(p.input)
        .corner_radius(9)
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn danger_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(13.0)).color(p.red))
        .fill(p.red_soft)
        .corner_radius(9)
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn).clicked()
}

pub fn link_button(ui: &mut Ui, p: &Palette, text: &str) -> bool {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(12.5)).color(p.accent))
        .frame(false);
    ui.add(btn).clicked()
}

pub fn small_reset_button(ui: &mut Ui, p: &Palette, enabled: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(26.0, 24.0),
        if enabled { Sense::click() } else { Sense::hover() },
    );
    let hovered = enabled && resp.hovered();
    if hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(6), p.hover);
    }
    let c = rect.center();
    let r = 6.0;
    let col = if !enabled {
        p.faint
    } else if hovered {
        p.accent
    } else {
        p.muted
    };
    // Painted circular arrow so the glyph doesn't depend on font coverage.
    let mut pts = Vec::new();
    let start = -0.35 * std::f32::consts::PI;
    let sweep = 1.65 * std::f32::consts::PI;
    for i in 0..=16 {
        let a = start + sweep * i as f32 / 16.0;
        pts.push(egui::pos2(c.x + r * a.cos(), c.y + r * a.sin()));
    }
    ui.painter()
        .add(egui::Shape::line(pts.clone(), Stroke::new(1.6, col)));
    // Arrow head at the arc end.
    let end = *pts.last().unwrap();
    let prev = pts[pts.len() - 2];
    let dir = (end - prev).normalized();
    let n = egui::vec2(-dir.y, dir.x);
    let tip = end + dir * 3.2;
    let a = end + n * 2.6 - dir * 0.2;
    let b = end - n * 2.6 - dir * 0.2;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![tip, a, b],
        col,
        Stroke::NONE,
    ));
    let clicked = enabled && resp.clicked();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    clicked
}

/// Custom animated toggle switch. Returns `Some(!checked)` when clicked.
pub fn toggle(ui: &mut Ui, p: &Palette, checked: bool, enabled: bool) -> Option<bool> {
    let desired = Vec2::new(42.0, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let t = ui.ctx().animate_bool(resp.id.with("t"), checked);
    let track = if !enabled {
        p.toggle_off.gamma_multiply(0.65)
    } else if checked {
        p.accent
    } else {
        p.toggle_off
    };
    ui.painter()
        .rect_filled(rect, rect.height() / 2.0, track);
    let radius = 9.0;
    let left = rect.left() + 3.0 + radius;
    let right = rect.right() - 3.0 - radius;
    let cx = left + (right - left) * t;
    let knob = if enabled {
        Color32::from_rgb(0xff, 0xff, 0xff)
    } else {
        p.muted
    };
    ui.painter()
        .circle_filled(egui::pos2(cx, rect.center().y), radius, knob);
    if enabled {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            return Some(!checked);
        }
    }
    None
}

/// Label + optional description on the left, toggle on the right.
pub fn toggle_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    desc: Option<&str>,
    checked: bool,
    enabled: bool,
) -> Option<bool> {
    let mut toggled = None;
    let full = ui.available_width();
    ui.horizontal(|ui| {
        let left_w = (full - 62.0).max(100.0);
        ui.vertical(|ui| {
            ui.set_max_width(left_w);
            ui.label(
                RichText::new(label)
                    .font(regular_font(13.5))
                    .color(if enabled { p.text } else { p.muted }),
            );
            if let Some(desc) = desc {
                if !desc.is_empty() {
                    ui.add_space(-3.0);
                    ui.label(
                        RichText::new(desc)
                            .font(regular_font(11.5))
                            .color(p.muted),
                    );
                }
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(v) = toggle(ui, p, checked, enabled) {
                toggled = Some(v);
            }
        });
    });
    toggled
}

/// Segmented pill selector. Returns the newly clicked index.
pub fn segmented(
    ui: &mut Ui,
    p: &Palette,
    options: &[&str],
    selected: usize,
    enabled: bool,
) -> Option<usize> {
    let mut clicked = None;
    Frame::new()
        .fill(p.input)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, label) in options.iter().enumerate() {
                    let active = i == selected;
                    let fg = if active { p.on_accent } else { p.text };
                    let fill = if active {
                        p.accent
                    } else if ui.rect_contains_pointer(ui.max_rect()) && !enabled {
                        Color32::TRANSPARENT
                    } else {
                        Color32::TRANSPARENT
                    };
                    let btn = egui::Button::new(
                        RichText::new(*label).font(regular_font(12.5)).color(fg),
                    )
                    .fill(fill)
                    .corner_radius(7)
                    .min_size(Vec2::new(64.0, 26.0));
                    if ui.add_enabled(enabled, btn).clicked() && !active {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

/// Themed combo box. Returns the newly selected value.
pub fn select<T: PartialEq + Clone>(
    ui: &mut Ui,
    _p: &Palette,
    id: &str,
    current: &T,
    options: &[(T, String)],
    width: f32,
    enabled: bool,
) -> Option<T> {
    let selected_text = options
        .iter()
        .find(|(v, _)| v == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| "—".to_owned());
    let mut chosen = None;
    ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(id)
            .width(width)
            .selected_text(
                RichText::new(selected_text)
                    .font(regular_font(12.5))
                    .color(_p.text),
            )
            .show_ui(ui, |ui| {
                for (value, label) in options {
                    if ui.selectable_label(*value == *current, label).clicked() {
                        chosen = Some(value.clone());
                    }
                }
            });
    });
    chosen
}

/// Custom-ish slider row with label, value readout, reset button and
/// description. Returns true when the value changed.
pub fn slider_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    desc: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    step: f64,
    unit: &str,
    decimals: usize,
    default_value: f64,
    enabled: bool,
) -> bool {
    let mut changed = false;
    let full = ui.available_width();
    ui.horizontal(|ui| {
        let left_w = (full - 120.0).max(100.0);
        ui.vertical(|ui| {
            ui.set_max_width(left_w);
            ui.label(
                RichText::new(label)
                    .font(regular_font(13.5))
                    .color(if enabled { p.text } else { p.muted }),
            );
            if !desc.is_empty() {
                ui.add_space(-3.0);
                ui.label(RichText::new(desc).font(regular_font(11.5)).color(p.muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let can_reset = enabled && (*value - default_value).abs() > 1e-9;
            if small_reset_button(ui, p, can_reset) {
                *value = default_value;
                changed = true;
            }
            let readout = format!("{:.*}{}", decimals, *value, unit);
            ui.label(
                RichText::new(readout)
                    .font(bold_font(12.5))
                    .color(if enabled { p.text } else { p.muted }),
            );
        });
    });
    ui.add_space(-2.0);
    ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(80.0);
    let resp = ui.add_enabled(
        enabled,
        egui::Slider::new(value, range)
            .show_value(false)
            .step_by(step.max(1e-6)),
    );
    if resp.changed() {
        changed = true;
    }
    ui.add_space(3.0);
    changed
}

pub fn hsep(ui: &mut Ui, p: &Palette) {
    ui.add_space(2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.border);
    ui.add_space(2.0);
}

/// Selectable card with title and help text; returns true when clicked.
pub fn choice_card(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    help: &str,
    selected: bool,
) -> bool {
    let width = ui.available_width();
    let resp = ui.allocate_ui_with_layout(
        Vec2::new(width, 56.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            Frame::new()
                .fill(if selected { p.accent_soft } else { p.input })
                .stroke(Stroke::new(
                    1.0,
                    if selected { p.accent } else { p.border },
                ))
                .corner_radius(CornerRadius::same(11))
                .inner_margin(Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.set_min_width(width - 30.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(title)
                                .font(bold_font(13.5))
                                .color(if selected { p.text } else { p.text }),
                        );
                        ui.label(RichText::new(help).font(regular_font(11.5)).color(p.muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        let c = rect.center();
                        ui.painter().circle_stroke(
                            c,
                            8.0,
                            Stroke::new(
                                1.5,
                                if selected { p.accent } else { p.border_strong },
                            ),
                        );
                        if selected {
                            ui.painter().circle_filled(c, 4.5, p.accent);
                        }
                    });
                });
        },
    );
    let response = resp.response.interact(Sense::click());
    let clicked = response.clicked();
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    clicked
}

/// Smooth ease-out curve preview graph.
pub fn curve_preview(
    ui: &mut Ui,
    p: &Palette,
    mode: smoothscroll_core::settings::EasingMode,
    tail: f64,
    animation_easing: bool,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().min(420.0), height),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(10), p.input);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let pad = 10.0;
    let inner = rect.shrink(pad);
    for i in 1..4 {
        let x = inner.left() + inner.width() * i as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(x, inner.top()), egui::pos2(x, inner.bottom())],
            Stroke::new(1.0, p.border.gamma_multiply(0.6)),
        );
        let y = inner.top() + inner.height() * i as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(inner.left(), y), egui::pos2(inner.right(), y)],
            Stroke::new(1.0, p.border.gamma_multiply(0.6)),
        );
    }
    let samples = smoothscroll_core::easing::sample_curve(mode, tail, animation_easing, 64);
    let mut points = Vec::with_capacity(samples.len());
    for (i, v) in samples.iter().enumerate() {
        let x = inner.left() + inner.width() * i as f32 / (samples.len() - 1).max(1) as f32;
        let y = inner.bottom() - inner.height() * (*v as f32).clamp(0.0, 1.0);
        points.push(egui::pos2(x, y));
    }
    painter.add(egui::Shape::line(points, Stroke::new(2.2, p.accent)));
    painter.circle_filled(
        egui::pos2(inner.right(), inner.top()),
        3.0,
        p.accent,
    );
}

/// Motion/V3 options shared by the profile editor (the global V3 card has a
/// richer layout in the Advanced tab).
pub fn motion_options_ui(
    ui: &mut Ui,
    p: &Palette,
    i18n: &crate::i18n::I18n,
    opts: &mut smoothscroll_core::settings::MotionOptions,
) {
    let t = |k: &str| i18n.t(k);
    section_label(ui, p, &t("motion_v3.title"));
    let precision_opts = [
        (smoothscroll_core::settings::Precision::Legacy, t("motion_v3.precision_legacy")),
        (smoothscroll_core::settings::Precision::Unit, t("motion_v3.precision_fine")),
        (smoothscroll_core::settings::Precision::Twelve, t("motion_v3.precision_explicit")),
    ];
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("motion_v3.precision")).font(regular_font(13.0)).color(p.text));
        if let Some(v) = select(ui, p, "motion_precision", &opts.precision, &precision_opts, 190.0, true) {
            opts.precision = v;
        }
    });
    if let Some(v) = toggle_row(ui, p, &t("motion_v3.mode_physics"), Some(&t("motion_v3.description")), opts.physics, true) {
        opts.physics = v;
        if v {
            opts.adaptive = false;
        }
    }
    if let Some(v) = toggle_row(ui, p, &t("motion_v3.mode_adaptive"), Some(&t("settings.easing_curve.AdaptiveDescription")), opts.adaptive, true) {
        opts.adaptive = v;
        if v {
            opts.physics = false;
        }
    }
    if let Some(v) = toggle_row(
        ui,
        p,
        &t("motion_v3.reversal"),
        Some(&t("motion_v3.reversal_desc")),
        opts.cancel_on_reversal,
        true,
    ) {
        opts.cancel_on_reversal = v;
    }
    if let Some(v) = toggle_row(
        ui,
        p,
        &t("motion_v3.cadence"),
        Some(&t("motion_v3.cadence_desc")),
        opts.detent_cadence,
        true,
    ) {
        opts.detent_cadence = v;
    }
    if let Some(v) = toggle_row(
        ui,
        p,
        &t("settings.easing_curve.Flick"),
        Some(&t("settings.easing_curve.FlickDescription")),
        opts.flick_momentum,
        true,
    ) {
        opts.flick_momentum = v;
    }
}
