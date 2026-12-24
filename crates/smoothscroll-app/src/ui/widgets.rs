//! Small themed widget helpers shared by the settings tabs, tray panel and
//! dialogs. Uses egui primitives with our palette so every screen stays
//! visually consistent and no external icon/emoji font is needed.

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, RichText, Sense,
    Stroke, Ui, Vec2,
};

use super::logic::roving_step;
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

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) -> egui::Response {
    ui.add_space(4.0);
    let resp = ui.label(
        RichText::new(text.to_uppercase())
            .font(bold_font(10.5))
            .color(p.faint),
    );
    ui.add_space(1.0);
    resp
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

/// Show a themed modal dialog: a centered card with a dimmed backdrop that
/// blocks interaction with the page behind it and traps focus/scroll, using
/// `egui::Modal`. The native `Window` title bar is replaced by a bold heading
/// inside the card; an empty `title` skips the heading (used by onboarding,
/// whose first step already paints its own heading).
///
/// `width` is the content width inside the card's 18 px margin. Returns the
/// content closure's result and whether this modal is the topmost one shown
/// this frame (the last modal shown wins).
pub fn modal_dialog<R>(
    ctx: &egui::Context,
    p: &Palette,
    id: &'static str,
    title: &str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let dark = p.bg.r() < 128;
    let frame = Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(18))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 110 } else { 45 }),
        });
    let resp = egui::Modal::new(egui::Id::unique(id))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(if dark { 110 } else { 60 }))
        .show(ctx, |ui| {
            ui.set_width(width);
            if !title.is_empty() {
                ui.label(RichText::new(title).font(bold_font(15.5)).color(p.text));
                ui.add_space(8.0);
            }
            add(ui)
        });
    (resp.inner, resp.is_top_modal)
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

fn secondary_button_response(
    ui: &mut Ui,
    p: &Palette,
    text: &str,
    enabled: bool,
) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(13.0)).color(p.text))
        .fill(p.input)
        .corner_radius(9)
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn secondary_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> bool {
    secondary_button_response(ui, p, text, enabled).clicked()
}

/// Secondary button whose visible label is generic (e.g. "Remove" on a
/// specific profile): expose the localized `aria` name to screen readers and
/// show it as hover text too.
pub fn secondary_button_aria(
    ui: &mut Ui,
    p: &Palette,
    text: &str,
    aria: &str,
    enabled: bool,
) -> bool {
    let resp = secondary_button_response(ui, p, text, enabled);
    let resp = resp.on_hover_text(aria);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, aria));
    resp.clicked()
}

fn danger_button_response(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(13.0)).color(p.red))
        .fill(p.red_soft)
        .corner_radius(9)
        .min_size(Vec2::new(0.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn danger_button(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> bool {
    danger_button_response(ui, p, text, enabled).clicked()
}

/// Danger button with an explicit accessible name/tooltip for generic labels
/// such as "Remove".
pub fn danger_button_aria(ui: &mut Ui, p: &Palette, text: &str, aria: &str, enabled: bool) -> bool {
    let resp = danger_button_response(ui, p, text, enabled);
    let resp = resp.on_hover_text(aria);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, aria));
    resp.clicked()
}

pub fn link_button(ui: &mut Ui, p: &Palette, text: &str) -> bool {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(12.5)).color(p.accent))
        .frame(false);
    ui.add(btn).clicked()
}

/// Icon-only link button (e.g. the "×" remove links): keeps the compact text
/// link look, but gives the icon a localized accessible name and hover text.
pub fn icon_link_button(ui: &mut Ui, p: &Palette, glyph: &str, aria: &str) -> bool {
    let btn = egui::Button::new(
        RichText::new(glyph)
            .font(regular_font(12.5))
            .color(p.accent),
    )
    .frame(false);
    let resp = ui.add(btn).on_hover_text(aria);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, aria));
    resp.clicked()
}

pub fn small_reset_button(ui: &mut Ui, p: &Palette, enabled: bool, aria: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(26.0, 24.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && resp.hovered();
    let focused = enabled && resp.has_focus();
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.hover);
    }
    if focused {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0, p.accent),
            egui::StrokeKind::Inside,
        );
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
    // The control paints only a glyph, so name it explicitly for screen
    // readers and show the same text as a hover hint.
    let resp = resp.on_hover_text(aria);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, aria));
    let clicked = enabled && resp.clicked();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    clicked
}

/// Custom animated toggle switch. Returns `Some(!checked)` when clicked.
pub fn toggle(ui: &mut Ui, p: &Palette, checked: bool, enabled: bool, label: &str) -> Option<bool> {
    let desired = Vec2::new(42.0, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let focused = enabled && resp.has_focus();
    let t = ui.ctx().animate_bool(resp.id.with("t"), checked);
    let track = if !enabled {
        p.toggle_off.gamma_multiply(0.65)
    } else if checked {
        p.accent
    } else {
        p.toggle_off
    };
    ui.painter().rect_filled(rect, rect.height() / 2.0, track);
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
    if focused {
        // Keyboard focus ring (Tab / Space / Enter). `Sense::click()` already
        // makes the switch focusable and egui turns Space/Enter into a click;
        // the ring makes the focused control visible.
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(14),
            Stroke::new(1.5, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    // AccessKit gets the switch role, checked state and the row label.
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, checked, label));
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
                    ui.label(RichText::new(desc).font(regular_font(11.5)).color(p.muted));
                }
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(v) = toggle(ui, p, checked, enabled, label) {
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
    let mut ids: Vec<egui::Id> = Vec::with_capacity(options.len());
    let mut focused: Option<usize> = None;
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
                    let btn =
                        egui::Button::new(RichText::new(*label).font(regular_font(12.5)).color(fg))
                            .fill(fill)
                            .corner_radius(7)
                            .min_size(Vec2::new(64.0, 26.0));
                    let resp = ui.add_enabled(enabled, btn);
                    ids.push(resp.id);
                    if resp.has_focus() {
                        focused = Some(i);
                        // Keep Left/Right for the roving segmented handler.
                        ui.ctx().memory_mut(|m| {
                            m.set_focus_lock_filter(
                                resp.id,
                                egui::EventFilter {
                                    horizontal_arrows: true,
                                    ..Default::default()
                                },
                            );
                        });
                    }
                    if resp.has_focus() {
                        ui.painter().rect_stroke(
                            resp.rect,
                            CornerRadius::same(7),
                            Stroke::new(1.5, p.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    // Expose the option as a radio button with its active state
                    // so screen readers announce the selected segment.
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, active, *label)
                    });
                    if resp.clicked() && !active {
                        clicked = Some(i);
                    }
                }
            });
        });
    // Roving arrow-key focus within the segmented radio group: Left/Right
    // move the selection (and focus) to the adjacent segment; Home/End jump
    // to the first/last one. `egui::Button` already handles Space/Enter.
    if enabled {
        if let Some(cur) = focused {
            let (left, right, home, end) = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowLeft),
                    i.key_pressed(Key::ArrowRight),
                    i.key_pressed(Key::Home),
                    i.key_pressed(Key::End),
                )
            });
            if left || right || home || end {
                let target = if home {
                    Some(0)
                } else if end {
                    Some(options.len().saturating_sub(1))
                } else {
                    roving_step(cur, options.len(), if left { -1 } else { 1 }, true)
                };
                if let Some(t) = target {
                    if let Some(id) = ids.get(t) {
                        ui.ctx().memory_mut(|m| m.request_focus(*id));
                    }
                    if t != selected {
                        clicked = Some(t);
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    clicked
}

/// Themed combo box. Returns the newly selected value.
///
/// `aria` is the localized accessible name exposed to screen readers
/// (`AccessKit` label on the combo button); the visible label/description is
/// painted separately by the caller, so the combo needs an explicit name.
pub fn select<T: PartialEq + Clone>(
    ui: &mut Ui,
    _p: &Palette,
    id: &str,
    aria: &str,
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
        let combo = egui::ComboBox::from_id_salt(id)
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
        combo.response.accessible_name(aria);
    });
    chosen
}

/// Single-line text input with an explicit accessible name. `hint` stays the
/// visual placeholder; screen readers announce `aria`, or the visible label
/// referenced by `label_id` when one sits next to the field. (egui's TextEdit
/// reports only `Role::TextInput` with the placeholder text, so an explicit
/// name or `labelled_by` relation is required for a useful AccessKit label.)
pub fn text_input(
    ui: &mut Ui,
    value: &mut String,
    hint: &str,
    aria: &str,
    label_id: Option<egui::Id>,
    width: f32,
    font: Option<egui::FontId>,
) -> egui::Response {
    let mut edit = egui::TextEdit::singleline(value).desired_width(width);
    if !hint.is_empty() {
        edit = edit.hint_text(hint);
    }
    if let Some(font) = font {
        edit = edit.font(font);
    }
    let resp = ui.add(edit);
    if let Some(id) = label_id {
        resp.labelled_by(id)
    } else {
        resp.accessible_name(aria)
    }
}

/// Custom-ish slider row with label, value readout, reset button and
/// description. Returns true when the value changed.
pub fn slider_row(
    ui: &mut Ui,
    p: &Palette,
    i18n: &crate::i18n::I18n,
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
    // The reset control paints only a circular-arrow glyph: name it with the
    // slider's label plus the localized "Reset to default" action.
    let reset_aria = format!("{}: {}", label, i18n.t("settings.reset_to_default"));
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
            if small_reset_button(ui, p, can_reset, &reset_aria) {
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
    // The visible label is painted separately; attach it to the slider itself
    // for AccessKit (role Slider, current numeric value and name).
    let slider_value = *value;
    resp.widget_info(|| egui::WidgetInfo::slider(enabled, slider_value, label));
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

/// Smooth ease-out curve preview graph.
pub fn curve_preview(
    ui: &mut Ui,
    p: &Palette,
    mode: smoothscroll_core::settings::EasingMode,
    tail: f64,
    animation_easing: bool,
    height: f32,
    aria: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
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
    painter.circle_filled(egui::pos2(inner.right(), inner.top()), 3.0, p.accent);
    // Painted graph: expose it as an image with a localized description
    // (mode + tail ratio) and show the same text as a hover hint.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, aria));
    resp.on_hover_text(aria)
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
        (
            smoothscroll_core::settings::Precision::Legacy,
            t("motion_v3.precision_legacy"),
        ),
        (
            smoothscroll_core::settings::Precision::Unit,
            t("motion_v3.precision_fine"),
        ),
        (
            smoothscroll_core::settings::Precision::Twelve,
            t("motion_v3.precision_explicit"),
        ),
    ];
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(t("motion_v3.precision"))
                .font(regular_font(13.0))
                .color(p.text),
        );
        let precision_aria = t("motion_v3.precision");
        if let Some(v) = select(
            ui,
            p,
            "motion_precision",
            &precision_aria,
            &opts.precision,
            &precision_opts,
            190.0,
            true,
        ) {
            opts.precision = v;
        }
    });
    if let Some(v) = toggle_row(
        ui,
        p,
        &t("motion_v3.mode_physics"),
        Some(&t("motion_v3.description")),
        opts.physics,
        true,
    ) {
        opts.physics = v;
        if v {
            opts.adaptive = false;
        }
    }
    if let Some(v) = toggle_row(
        ui,
        p,
        &t("motion_v3.mode_adaptive"),
        Some(&t("settings.easing_curve.AdaptiveDescription")),
        opts.adaptive,
        true,
    ) {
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
