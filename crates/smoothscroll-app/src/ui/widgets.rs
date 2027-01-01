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

thread_local! {
    /// Last upper-cased section heading. Section labels are static UI strings,
    /// so caching the last conversion avoids re-allocating the uppercase text
    /// (often non-ASCII, e.g. Cyrillic/Devanagari) on every frame.
    static LAST_UPPER: std::cell::RefCell<(String, String)> =
        const { std::cell::RefCell::new((String::new(), String::new())) };
}

fn cached_uppercase(text: &str) -> String {
    LAST_UPPER.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.0 == text {
            return cache.1.clone();
        }
        let upper = text.to_uppercase();
        *cache = (text.to_owned(), upper.clone());
        upper
    })
}

pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) -> egui::Response {
    ui.add_space(4.0);
    let resp = ui.label(
        RichText::new(cached_uppercase(text))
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
            let mut builder = egui::UiBuilder::new().accessibility_role(egui::Role::Dialog);
            if !title.is_empty() {
                builder = builder.accessibility_label(title);
            }
            ui.scope_builder(builder, |ui| {
                if !title.is_empty() {
                    let heading = ui.add(egui::Label::new(
                        RichText::new(title).font(bold_font(15.5)).color(p.text),
                    ));
                    heading.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Heading, true, title)
                    });
                    ui.add_space(8.0);
                }
                add(ui)
            })
            .inner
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

/// Paint a clear 2 px keyboard-focus ring outside `rect`. Uses the high-
/// contrast text token so it stays distinct from the accent fill, hover fill
/// and the button's own 1 px border in both light and dark palettes.
fn paint_focus_ring(ui: &Ui, rect: egui::Rect, color: Color32) {
    ui.painter().rect_stroke(
        rect.expand(2.0),
        CornerRadius::same(10),
        Stroke::new(2.0, color),
        egui::StrokeKind::Outside,
    );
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
    let resp = ui.add_enabled(enabled, btn);
    if enabled && resp.has_focus() {
        paint_focus_ring(ui, resp.rect, p.text);
    }
    resp.clicked()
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
    let resp = ui.add(btn);
    if resp.has_focus() {
        paint_focus_ring(ui, resp.rect, p.accent);
    }
    resp.clicked()
}

/// Link button with a short visible label but a longer accessible name and
/// hover description (for actions whose accessible text names the target,
/// e.g. "Reset step size for <device>").
pub fn link_button_aria(ui: &mut Ui, p: &Palette, text: &str, aria: &str) -> bool {
    let btn = egui::Button::new(RichText::new(text).font(regular_font(12.5)).color(p.accent))
        .frame(false);
    let resp = ui.add(btn);
    let resp = resp.on_hover_text(aria);
    if resp.has_focus() {
        paint_focus_ring(ui, resp.rect, p.accent);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, aria));
    resp.clicked()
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
    let resp = ui.add(btn);
    let resp = resp.on_hover_text(aria);
    if resp.has_focus() {
        paint_focus_ring(ui, resp.rect, p.accent);
    }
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

/// Single-line width of `text` in `font`, used by the responsive row and
/// segmented layout to decide whether a label and its control fit side by
/// side before allocating either.
fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        .size()
        .x
}

/// Accessible name for one option of a named radio group: `"Group: Option"`.
/// Screen readers otherwise announce only the isolated option label ("Ctrl",
/// "Light", "Physics") without the question it answers.
pub fn grouped_aria(group: &str, label: &str) -> String {
    format!("{group}: {label}")
}

/// Horizontal gap between segment pills.
const SEG_GAP: f32 = 2.0;
/// Frame margins around the pill row: 3 px inner margin + 1 px stroke, twice.
const SEG_FRAME_CHROME: f32 = 8.0;
/// Minimum pill width in the original roomy layout.
const SEG_MIN_W: f32 = 64.0;
/// Compact fallback once the roomy row no longer fits: 6 px horizontal
/// padding and a 28 px minimum pill width. (A button's frame absorbs its
/// stroke into the inner margin, so the horizontal chrome is exactly
/// `2 * button_padding.x`.)
const SEG_COMPACT_PAD_X: f32 = 6.0;
const SEG_COMPACT_MIN_W: f32 = 28.0;

/// Pill widths and row packing for one segmented selector at the current
/// available width.
struct SegmentedPlan {
    widths: Vec<f32>,
    /// Option indices per row; a single row in the normal case.
    rows: Vec<Vec<usize>>,
    /// Horizontal button padding to apply while drawing this plan.
    pad_x: f32,
    /// True for a pill clamped narrower than its label (label must wrap).
    wrap: Vec<bool>,
}

/// Outer width of a row of pills, including the gaps and the frame chrome.
fn segmented_outer(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + SEG_GAP * widths.len().saturating_sub(1) as f32 + SEG_FRAME_CHROME
}

/// Natural outer width of a [`segmented`] selector in its original roomy
/// single-row layout. Callers that place a label beside a segmented control
/// use this to decide whether both fit on one row before laying them out.
pub fn segmented_natural_width(ui: &Ui, options: &[&str]) -> f32 {
    if options.is_empty() {
        return 0.0;
    }
    let pad = ui.spacing().button_padding.x;
    let widths: Vec<f32> = options
        .iter()
        .map(|label| (text_width(ui, label, regular_font(12.5)) + 2.0 * pad).max(SEG_MIN_W))
        .collect();
    segmented_outer(&widths)
}

/// Pick the segmented layout for the current available width: the original
/// roomy row when it fits; a padded-down row when only the pill padding makes
/// it overflow; otherwise greedily wrapped rows so no pill is clipped or
/// pushed off the card (e.g. ru/hi A/B scenario labels in a narrower card).
fn segmented_plan(ui: &Ui, options: &[&str]) -> SegmentedPlan {
    let n = options.len();
    let available = ui.available_width();
    let text_widths: Vec<f32> = options
        .iter()
        .map(|label| text_width(ui, label, regular_font(12.5)))
        .collect();
    let natural_pad = ui.spacing().button_padding.x;
    let natural: Vec<f32> = text_widths
        .iter()
        .map(|w| (w + 2.0 * natural_pad).max(SEG_MIN_W))
        .collect();
    if n == 0 || segmented_outer(&natural) <= available {
        return SegmentedPlan {
            widths: natural,
            rows: if n == 0 {
                Vec::new()
            } else {
                vec![(0..n).collect()]
            },
            pad_x: natural_pad,
            wrap: vec![false; n],
        };
    }
    let compact: Vec<f32> = text_widths
        .iter()
        .map(|w| (w + 2.0 * SEG_COMPACT_PAD_X).max(SEG_COMPACT_MIN_W))
        .collect();
    if segmented_outer(&compact) <= available {
        return SegmentedPlan {
            widths: compact,
            rows: vec![(0..n).collect()],
            pad_x: SEG_COMPACT_PAD_X,
            wrap: vec![false; n],
        };
    }
    // Even the compact pills do not fit on one row: wrap greedily, never
    // splitting a pill. A pill wider than the whole row (only reachable below
    // the supported 900×600 minimum window) is clamped and its label wraps.
    let inner_available = (available - SEG_FRAME_CHROME).max(1.0);
    let widths: Vec<f32> = compact.iter().map(|w| w.min(inner_available)).collect();
    let wrap: Vec<bool> = compact.iter().map(|w| *w > inner_available).collect();
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut row: Vec<usize> = Vec::new();
    let mut row_width = 0.0;
    for (i, &width) in widths.iter().enumerate() {
        let gap = if row.is_empty() { 0.0 } else { SEG_GAP };
        if !row.is_empty() && row_width + gap + width > inner_available {
            rows.push(std::mem::take(&mut row));
            row_width = width;
        } else {
            row_width += gap + width;
        }
        row.push(i);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    SegmentedPlan {
        widths,
        rows,
        pad_x: SEG_COMPACT_PAD_X,
        wrap,
    }
}

/// Segmented pill selector. Returns the newly clicked index.
///
/// `group` is the localized name of the question the options answer; each
/// option is exposed to screen readers as `"Group: Option"` so an isolated
/// radio button ("Ctrl", "Light", "Physics") still says what it selects. The
/// row keeps its original roomy single-row layout when it fits and compacts /
/// wraps when it does not (900×600 minimum window with long translations), so
/// no option is clipped or pushed outside the card.
pub fn segmented(
    ui: &mut Ui,
    p: &Palette,
    group: &str,
    options: &[&str],
    selected: usize,
    enabled: bool,
) -> Option<usize> {
    let mut clicked = None;
    let mut ids: Vec<egui::Id> = Vec::with_capacity(options.len());
    let mut focused: Option<usize> = None;
    let plan = segmented_plan(ui, options);
    Frame::new()
        .fill(p.input)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().button_padding.x = plan.pad_x;
            let mut option = |ui: &mut Ui, i: usize| {
                let label = options[i];
                let active = i == selected;
                let fg = if active { p.on_accent } else { p.text };
                let fill = if active {
                    p.accent
                } else {
                    Color32::TRANSPARENT
                };
                let btn =
                    egui::Button::new(RichText::new(label).font(regular_font(12.5)).color(fg))
                        .fill(fill)
                        .corner_radius(7)
                        .min_size(Vec2::new(plan.widths[i], 26.0));
                let btn = if plan.wrap[i] { btn.wrap() } else { btn };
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
                    ui.painter().rect_stroke(
                        resp.rect,
                        CornerRadius::same(7),
                        Stroke::new(1.5, p.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                // Expose the option as a radio button in its named group so
                // screen readers announce both the question and the state.
                let aria_name = grouped_aria(group, label);
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::RadioButton,
                        enabled,
                        active,
                        aria_name.as_str(),
                    )
                });
                if resp.clicked() && !active {
                    clicked = Some(i);
                }
            };
            if plan.rows.len() <= 1 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = SEG_GAP;
                    for i in 0..options.len() {
                        option(ui, i);
                    }
                });
            } else {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = SEG_GAP;
                    for row in &plan.rows {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = SEG_GAP;
                            for &i in row {
                                option(ui, i);
                            }
                        });
                    }
                });
            }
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

/// Label shown for `current` in a [`select`]: the matching option's label, or
/// the first option when the current value is unknown. (The old bare "—" told
/// the user nothing and showed up whenever a persisted value was non-canonical
/// or referenced a missing profile.)
fn select_label<T: PartialEq>(options: &[(T, String)], current: &T) -> String {
    options
        .iter()
        .find(|(v, _)| v == current)
        .map(|(_, label)| label.clone())
        .or_else(|| options.first().map(|(_, label)| label.clone()))
        .unwrap_or_default()
}

/// Width a [`select`] combo actually occupies: the wider of `min_width` and
/// the selected label plus button padding, icon and icon gap (matching
/// `ComboBox`'s atom layout). Used by [`select_row`] to pick the side-by-side
/// or stacked layout before allocating the combo.
fn select_width(ui: &Ui, min_width: f32, selected_label: &str) -> f32 {
    let spacing = ui.spacing();
    let text = text_width(ui, selected_label, regular_font(12.5));
    // Horizontal button margin (frame stroke is absorbed into the inner
    // margin), the icon gap and the combo's dropdown icon.
    let chrome = 2.0 * spacing.button_padding.x + spacing.icon_spacing + spacing.icon_width;
    (text + chrome).max(min_width)
}

/// Natural single-line width of the label/description block painted beside a
/// control.
fn label_block_width(ui: &Ui, label: &str, desc: Option<&str>, label_size: f32) -> f32 {
    let mut width = text_width(ui, label, regular_font(label_size));
    if let Some(desc) = desc {
        width = width.max(text_width(ui, desc, regular_font(11.5)));
    }
    width
}

/// Paint a settings-row label with its optional description, matching the
/// original row typography (title `label_size`, description 11.5).
fn label_block(ui: &mut Ui, p: &Palette, label: &str, desc: Option<&str>, label_size: f32) {
    ui.label(
        RichText::new(label)
            .font(regular_font(label_size))
            .color(p.text),
    );
    if let Some(desc) = desc {
        ui.label(RichText::new(desc).font(regular_font(11.5)).color(p.muted));
    }
}

/// Label (+ optional description) on the left and a control on the right.
///
/// When both fit side by side this reproduces the original row layout (label
/// block left, control right-aligned). Otherwise — e.g. the 900×600 minimum
/// window with long es/hi/it/tr/ru/pt-BR labels — the label block is placed
/// above the control instead of overlapping or clipping it. `control_width`
/// is the control's natural width (for a segmented control use
/// [`segmented_natural_width`]; for a combo box use [`select_row`]);
/// `label_size` matches the row's title font.
pub fn label_control_row<R>(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    desc: Option<&str>,
    label_size: f32,
    control_width: f32,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> R {
    let full = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let label_w = label_block_width(ui, label, desc, label_size);
    // Small slack: egui rounds text and allocations to the pixel grid.
    let stacked = label_w + gap + control_width > full + 0.5;
    if stacked {
        ui.vertical(|ui| {
            ui.set_max_width(full);
            label_block(ui, p, label, desc, label_size);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| add_control(ui))
                    .inner
            })
            .inner
        })
        .inner
    } else {
        ui.horizontal(|ui| {
            ui.vertical(|ui| label_block(ui, p, label, desc, label_size));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| add_control(ui))
                .inner
        })
        .inner
    }
}

/// Labelled [`select`] row: label/description on the left and the combo on the
/// right, stacking the combo under the label when the row is too narrow for
/// the long translation plus the selected option text (900×600 minimum
/// window), so the combo never overlaps the label. Returns the newly selected
/// value.
#[allow(clippy::too_many_arguments)]
pub fn select_row<T: PartialEq + Clone>(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
    aria: &str,
    current: &T,
    options: &[(T, String)],
    min_width: f32,
    enabled: bool,
) -> Option<T> {
    let selected = select_label(options, current);
    let control_width = select_width(ui, min_width, &selected);
    label_control_row(ui, p, label, desc, 13.5, control_width, |ui| {
        select(ui, p, id, aria, current, options, min_width, enabled)
    })
}

/// Themed combo box. Returns the newly selected value.
///
/// `aria` is the localized accessible name exposed to screen readers
/// (`AccessKit` label on the combo button); the visible label/description is
/// painted separately by the caller, so the combo needs an explicit name.
///
/// If `current` is not one of `options` the first option's label is shown
/// instead of a bare "—", so a non-canonical or unknown persisted value still
/// reads as a real value.
#[allow(
    clippy::too_many_arguments,
    reason = "small immediate-mode widget helper mirrors egui's explicit context/palette/accessibility inputs"
)]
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
    let selected_text = select_label(options, current);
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
#[allow(
    clippy::too_many_arguments,
    reason = "small immediate-mode widget helper passes explicit layout, label, range and value metadata"
)]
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

/// Info/summary row: label on the left, value on the right. Long values (error
/// text, paths, profile names) wrap under the label instead of overflowing the
/// card at the 900x600 minimum width.
pub fn info_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &str,
    label_size: f32,
    value_size: f32,
) {
    let full = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let label_w = text_width(ui, label, regular_font(label_size));
    let value_w = text_width(ui, value, regular_font(value_size));
    if label_w + gap + value_w > full + 0.5 {
        ui.vertical(|ui| {
            ui.set_max_width(full);
            ui.label(
                RichText::new(label)
                    .font(regular_font(label_size))
                    .color(p.muted),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .font(regular_font(value_size))
                        .color(p.text),
                )
                .wrap(),
            );
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .font(regular_font(label_size))
                    .color(p.muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(value)
                        .font(regular_font(value_size))
                        .color(p.text),
                );
            });
        });
    }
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
        let y = inner.bottom() - inner.height() * (*v).clamp(0.0, 1.0);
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
    // The engine always cancels remaining travel on reversal; the stored
    // `cancel_on_reversal` flag is inert. Show it forced on and non-editable
    // instead of letting edits suggest they change behavior.
    let _ = toggle_row(
        ui,
        p,
        &t("motion_v3.reversal"),
        Some(&t("motion_v3.reversal_desc")),
        true,
        false,
    );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{normalize_locale, I18n, LOCALES};
    use crate::ui::theme;
    use eframe::egui::{Pos2, RawInput, Rect};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let p = theme::palette(true);
        theme::apply_style(&ctx, &p, true);
        ctx
    }

    fn screen(w: f32, h: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))
    }

    /// Run `f` inside a top-down column of `width` logical px (the settings
    /// card content width) and return both the closure result and the rect the
    /// content actually occupied, so tests can assert nothing overflows.
    fn run_in_column<R>(
        ctx: &egui::Context,
        width: f32,
        f: impl FnOnce(&mut Ui) -> R,
    ) -> (R, Rect) {
        let mut result: Option<R> = None;
        let mut used = Rect::NOTHING;
        let mut f = Some(f);
        let out = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen(1200.0, 800.0)),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, 600.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            // `run_ui` takes an `FnMut`, so the `FnOnce` payload
                            // is moved out of an `Option` on its single call.
                            let f = f.take().expect("column closure runs once");
                            let r = ui.scope(f);
                            result = Some(r.inner);
                            used = r.response.rect;
                        },
                    );
                });
            },
        );
        out.drop_without_applying_deltas();
        (result.expect("column closure ran"), used)
    }

    fn scenario_labels(i18n: &I18n) -> Vec<String> {
        ["demo_single", "demo_rolling", "demo_reversal", "demo_flick"]
            .iter()
            .map(|k| i18n.t(&format!("motion_v3.{k}")))
            .collect()
    }

    fn quick_modifier_labels(i18n: &I18n) -> Vec<String> {
        ["none", "ctrl", "alt", "shift", "ctrl_alt"]
            .iter()
            .map(|k| i18n.t(&format!("settings.quick_scroll_modifier.{k}")))
            .collect()
    }

    /// UI-7: the segmented selectors must never allocate wider than the card
    /// content they sit in, in every bundled locale, at both the default 1040
    /// window (727 px wide card content) and the 900×600 minimum (587 px).
    /// Long ru/hi labels must wrap onto a second row rather than being clipped
    /// or pushed outside the card.
    #[test]
    fn segmented_selectors_never_overflow_the_card_in_any_locale() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let mut compacted = 0usize;
        let mut wrapped_below_minimum = 0usize;
        for &loc in LOCALES {
            let i18n = I18n::new(loc);
            let scenario = scenario_labels(&i18n);
            let scenario_refs: Vec<&str> = scenario.iter().map(String::as_str).collect();
            let quick = quick_modifier_labels(&i18n);
            let quick_refs: Vec<&str> = quick.iter().map(String::as_str).collect();
            for width in [480.0_f32, 587.0_f32, 727.0_f32] {
                for (group, options) in [
                    ("Input scenario", &scenario_refs),
                    ("Quick scroll modifier", &quick_refs),
                ] {
                    let mut used = egui::Rect::NOTHING;
                    let mut natural = 0.0;
                    let out = ctx.run_ui(
                        RawInput {
                            screen_rect: Some(screen(900.0, 800.0)),
                            ..Default::default()
                        },
                        |ui| {
                            egui::CentralPanel::default().show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(width, 400.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        let r = ui.scope(|ui| {
                                            natural = segmented_natural_width(ui, options);
                                            let _ = segmented(ui, &p, group, options, 0, true);
                                        });
                                        used = r.response.rect;
                                    },
                                );
                            });
                        },
                    );
                    out.drop_without_applying_deltas();
                    assert!(
                        used.width() <= width + 0.5,
                        "{loc} at {width}px: {group} uses {:.1}px (natural {natural:.1}px) \
                         and overflows the available width",
                        used.width()
                    );
                    if natural > width + 0.5 {
                        compacted += 1;
                    }
                    if width < 500.0 && used.height() > 40.0 {
                        wrapped_below_minimum += 1;
                    }
                }
            }
        }
        assert!(
            compacted > 0,
            "expected ru/hi labels to exceed the natural row width and use the compact/wrap path"
        );
        assert!(
            wrapped_below_minimum > 0,
            "expected ru/hi segmented rows to wrap when the card is narrower than the compact row"
        );
    }

    /// The roomy single-row layout (and therefore the default 1040 look) is
    /// unchanged whenever the natural width fits, and the measured natural
    /// width matches what the roomy selector actually renders.
    #[test]
    fn segmented_natural_width_matches_rendered_roomy_row() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let i18n = I18n::new("en");
        let theme_labels = ["System", "Light", "Dark"];
        let scenario = scenario_labels(&i18n);
        let scenario_refs: Vec<&str> = scenario.iter().map(String::as_str).collect();
        for options in [&theme_labels[..], &scenario_refs[..]] {
            let mut natural = 0.0;
            let mut rendered = 0.0;
            let out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen(1200.0, 400.0)),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(1000.0, 200.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                let r = ui.scope(|ui| {
                                    natural = segmented_natural_width(ui, options);
                                    let _ = segmented(ui, &p, "Group", options, 0, true);
                                });
                                rendered = r.response.rect.width();
                            },
                        );
                    });
                },
            );
            out.drop_without_applying_deltas();
            assert!(
                (natural - rendered).abs() <= 1.0,
                "natural width {natural:.1} != rendered {rendered:.1} for {options:?}"
            );
        }
    }

    /// UI-10: each segmented option is exposed as a radio button whose
    /// accessible name includes the visible group label, and the selected
    /// state is preserved.
    #[test]
    fn segmented_options_expose_group_name_to_accesskit() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = theme::palette(true);
        theme::apply_style(&ctx, &p, true);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen(600.0, 200.0)),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = segmented(ui, &p, "Theme", &["System", "Light", "Dark"], 1, true);
                });
            },
        );
        let update = out
            .platform_output
            .accesskit_update
            .take()
            .expect("accesskit tree update");
        // Release the font atlas delta before any assertion can unwind (a
        // dropped non-empty `TexturesDelta` aborts the test process).
        out.drop_without_applying_deltas();
        // egui 0.38 exposes `WidgetInfo::selected` to AccessKit through the
        // `toggled` property (`set_toggled`), which radio buttons announce as
        // their selected state.
        let mut radios: Vec<(String, bool)> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.role() == egui::Role::RadioButton {
                    Some((
                        node.label().unwrap_or_default().to_owned(),
                        matches!(node.toggled(), Some(egui::accesskit::Toggled::True)),
                    ))
                } else {
                    None
                }
            })
            .collect();
        radios.sort();
        assert_eq!(
            radios,
            vec![
                ("Theme: Dark".to_owned(), false),
                ("Theme: Light".to_owned(), true),
                ("Theme: System".to_owned(), false),
            ]
        );
    }

    /// UI-7: a label/description + control row stays side by side when it
    /// fits (the original 1040 look) and stacks the control below the label
    /// when it does not, keeping the control right-aligned and inside the
    /// available width. Uses the real shift+wheel row in every locale.
    #[test]
    fn label_control_row_stacks_only_when_the_row_does_not_fit() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let mut stacked_at_minimum = 0usize;
        for &loc in LOCALES {
            let i18n = I18n::new(loc);
            let title = i18n.t("settings.shift_wheel_conversion.title");
            let desc = i18n.t("settings.shift_wheel_conversion.desc");
            let keep = i18n.t("settings.shift_wheel_conversion.keep_vertical");
            // Real combo width for the default selected option (the combo grows
            // with its selected text, which is what made ru overflow).
            let (control, _) = run_in_column(&ctx, 1000.0, |ui| select_width(ui, 210.0, &keep));
            assert!(control >= 210.0);
            for width in [587.0_f32, 727.0_f32] {
                let ((row, control_rect), used) = run_in_column(&ctx, width, |ui| {
                    let row = ui.available_rect_before_wrap();
                    let r = label_control_row(ui, &p, &title, Some(&desc), 13.5, control, |ui| {
                        ui.allocate_exact_size(Vec2::new(control, 28.0), Sense::hover())
                    });
                    (row, r.0)
                });
                assert!(
                    control_rect.right() <= row.right() + 0.5
                        && control_rect.left() >= row.left() - 0.5,
                    "{loc} @ {width}: control {control_rect:?} escapes row {row:?}"
                );
                assert!(
                    used.width() <= width + 0.5,
                    "{loc} @ {width}: row uses {:.1}px and overflows",
                    used.width()
                );
                assert!(
                    (row.right() - control_rect.right()).abs() <= 1.0,
                    "{loc} @ {width}: control should stay right-aligned"
                );
                let stacked = control_rect.top() > row.top() + 20.0;
                if width < 600.0 && stacked {
                    stacked_at_minimum += 1;
                }
                // Default 1040 layout is preserved where the row fits; long
                // translations stack at the 900×600 minimum instead of
                // overlapping the combo.
                if loc == "en" && width > 600.0 {
                    assert!(
                        !stacked,
                        "en @ {width}: the default 1040 row must stay side by side"
                    );
                }
                if loc == "ru" && width < 600.0 {
                    assert!(
                        stacked,
                        "ru @ {width}: the long shift+wheel row must stack at the minimum window"
                    );
                }
                if stacked {
                    // The control starts below the label block, not on top of it.
                    assert!(control_rect.top() >= row.top() + 30.0);
                }
            }
        }
        assert!(
            stacked_at_minimum > 0,
            "expected long-language rows to stack at the 900×600 minimum"
        );
    }

    /// UI-7: `select_width` must predict the real combo width, otherwise the
    /// fit decision would be wrong. `select_row` must also keep the real
    /// combo inside the available width for every select row and locale.
    #[test]
    fn select_rows_never_overflow_the_card_in_any_locale() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let mut stacked_at_minimum = 0usize;
        for &loc in LOCALES {
            let i18n = I18n::new(loc);
            // shift+wheel, wheel output mode, reduce motion, language, easing.
            type RowSpec = (String, String, Vec<(String, String)>, f32, String);
            let rows: Vec<RowSpec> = vec![
                (
                    i18n.t("settings.shift_wheel_conversion.title"),
                    i18n.t("settings.shift_wheel_conversion.desc"),
                    vec![
                        (
                            "preserve".to_owned(),
                            i18n.t("settings.shift_wheel_conversion.keep_vertical"),
                        ),
                        (
                            "convert".to_owned(),
                            i18n.t("native.vertical_to_horizontal"),
                        ),
                    ],
                    210.0,
                    "preserve".to_owned(),
                ),
                (
                    i18n.t("settings.wheel_output_mode.title"),
                    i18n.t("settings.wheel_output_mode.desc"),
                    vec![
                        (
                            "smooth".to_owned(),
                            i18n.t("settings.wheel_output_mode.smooth"),
                        ),
                        (
                            "notches".to_owned(),
                            i18n.t("settings.wheel_output_mode.notches"),
                        ),
                        ("raw".to_owned(), i18n.t("settings.wheel_output_mode.raw")),
                    ],
                    200.0,
                    "smooth".to_owned(),
                ),
                (
                    i18n.t("settings.reduce_motion.title"),
                    i18n.t("settings.reduce_motion.desc"),
                    vec![
                        ("auto".to_owned(), i18n.t("settings.reduce_motion.auto")),
                        ("always".to_owned(), i18n.t("settings.reduce_motion.always")),
                        ("never".to_owned(), i18n.t("settings.reduce_motion.never")),
                    ],
                    190.0,
                    "auto".to_owned(),
                ),
                (
                    i18n.t("section.language"),
                    i18n.t("language.select_label"),
                    LOCALES
                        .iter()
                        .map(|l| (l.to_string(), i18n.language_name(l)))
                        .collect(),
                    190.0,
                    loc.to_owned(),
                ),
            ];
            for (title, desc, options, min_width, current) in rows {
                for width in [587.0_f32, 727.0_f32] {
                    let (selected, used) = run_in_column(&ctx, width, |ui| {
                        let selected = select_label(&options, &current);
                        assert_ne!(selected, "—", "select fallback must never be an em dash");
                        let _ = select_row(
                            ui,
                            &p,
                            "row",
                            &title,
                            Some(&desc),
                            &title,
                            &current,
                            &options,
                            min_width,
                            true,
                        );
                        // The combo right-aligns to the column edge, so the
                        // scope rect spans the column; an overflowing combo
                        // would push `min_rect` past the column bounds.
                        selected
                    });
                    let _ = selected;
                    assert!(
                        used.width() <= width + 0.5,
                        "{loc} at {width}px: select row {title:?} uses {used:?} and overflows"
                    );
                    if width < 600.0 && used.height() > 48.0 {
                        stacked_at_minimum += 1;
                    }
                }
            }
        }
        assert!(
            stacked_at_minimum > 0,
            "expected at least one long-language select row to stack at the 900×600 minimum"
        );
    }

    /// UI-8: a non-canonical or unknown value never renders as the bare "—"
    /// placeholder; it falls back to the first option. The language picker
    /// normalizes persisted tags before matching (`zh-CN` -> 中文, `en-US`/empty
    /// /unknown -> English).
    #[test]
    fn select_falls_back_to_first_option_and_language_picker_normalizes() {
        let opts = vec![
            ("en".to_owned(), "English".to_owned()),
            ("zh".to_owned(), "中文".to_owned()),
        ];
        assert_eq!(select_label(&opts, &"zh".to_owned()), "中文");
        assert_eq!(select_label(&opts, &"xx".to_owned()), "English");
        assert_ne!(select_label(&opts, &"xx".to_owned()), "—");
        assert_eq!(select_label::<String>(&[], &"zh".to_owned()), "");

        let picker: Vec<(String, String)> = LOCALES
            .iter()
            .map(|loc| (loc.to_string(), I18n::new("en").language_name(loc)))
            .collect();
        for (tag, expected_label) in [
            ("zh-CN", "中文"),
            ("zh_CN", "中文"),
            ("en-US", "English"),
            ("EN", "English"),
            ("", "English"),
            ("xx", "English"),
            ("pt-br", "Português (Brasil)"),
        ] {
            let cur = normalize_locale(tag);
            assert_eq!(select_label(&picker, &cur), expected_label, "{tag:?}");
        }
    }

    /// `select_width` must match the real combo width (the combo grows with
    /// its selected label), otherwise the row fit decision used to keep the
    /// label and combo side by side would be wrong.
    #[test]
    fn select_width_matches_rendered_combo() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let i18n = I18n::new("ru");
        let keep = i18n.t("settings.shift_wheel_conversion.keep_vertical");
        let options = vec![
            ("preserve".to_owned(), keep.clone()),
            (
                "convert".to_owned(),
                i18n.t("native.vertical_to_horizontal"),
            ),
        ];
        for min_width in [190.0_f32, 210.0_f32, 400.0_f32] {
            let (predicted, used) = run_in_column(&ctx, 1000.0, |ui| {
                let predicted = select_width(ui, min_width, &keep);
                let _ = select(
                    ui,
                    &p,
                    "shift_behavior",
                    "aria",
                    &"preserve".to_owned(),
                    &options,
                    min_width,
                    true,
                );
                predicted
            });
            assert!(
                (predicted - used.width()).abs() <= 1.0,
                "min_width {min_width}: predicted combo width {predicted:.1} != rendered {:.1}",
                used.width()
            );
        }
    }

    /// UI-7: the quick-scroll modifier row (label + 5-way segmented) keeps the
    /// original one-row layout at the default 1040 and stacks at 900×600 for
    /// the long translations that used to overlap the rightmost "Ctrl + Alt"
    /// segment.
    #[test]
    fn quick_modifier_row_fits_minimum_window_in_every_locale() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let mut stacked = Vec::new();
        for &loc in LOCALES {
            let i18n = I18n::new(loc);
            let title = i18n.t("settings.quick_scroll_modifier.title");
            let labels = quick_modifier_labels(&i18n);
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            for width in [587.0_f32, 727.0_f32] {
                let ((), used) = run_in_column(&ctx, width, |ui| {
                    let control_width = segmented_natural_width(ui, &label_refs);
                    label_control_row(ui, &p, &title, None, 13.0, control_width, |ui| {
                        let _ = segmented(ui, &p, &title, &label_refs, 0, true);
                    });
                });
                assert!(
                    used.width() <= width + 0.5,
                    "{loc} @ {width}: quick modifier row uses {:.1}px and overflows",
                    used.width()
                );
                // One row (label beside the 36 px segmented) is ~40 px tall;
                // stacked label + segmented is > 60 px.
                let is_stacked = used.height() > 55.0;
                if width < 600.0 {
                    if is_stacked {
                        stacked.push(loc);
                    }
                } else if loc == "en" {
                    assert!(
                        !is_stacked,
                        "en @ {width}: the default 1040 row must stay on one row"
                    );
                }
            }
        }
        // Audit UI-7: the long es/it/ru/pt-BR translations overflowed the
        // 900×600 minimum and must now stack; en/zh (and hi/tr, whose real
        // bundled-font rows fit in 587 px) stay on one row.
        for loc in ["es", "it", "ru", "pt-BR"] {
            assert!(
                stacked.contains(&loc),
                "{loc} should stack at 900×600; stacked={stacked:?}"
            );
        }
        assert!(
            !stacked.contains(&"en")
                && !stacked.contains(&"zh")
                && !stacked.contains(&"hi")
                && !stacked.contains(&"tr"),
            "en/zh/hi/tr fit on one row at 900×600; stacked={stacked:?}"
        );
    }

    /// UI-7: the theme row (label + 3-way segmented) is short enough to stay
    /// on one row at the 900×600 minimum in every locale.
    #[test]
    fn theme_row_stays_on_one_row_at_minimum_window() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        for &loc in LOCALES {
            let i18n = I18n::new(loc);
            let title = i18n.t("settings.theme.title");
            let desc = i18n.t("settings.theme.desc");
            let labels = [
                i18n.t("settings.theme.System"),
                i18n.t("settings.theme.Light"),
                i18n.t("settings.theme.Dark"),
            ];
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let ((), used) = run_in_column(&ctx, 587.0, |ui| {
                let control_width = segmented_natural_width(ui, &label_refs);
                label_control_row(ui, &p, &title, Some(&desc), 13.5, control_width, |ui| {
                    let _ = segmented(ui, &p, &title, &label_refs, 0, true);
                });
            });
            assert!(
                used.width() <= 587.5,
                "{loc}: theme row uses {:.1}px and overflows",
                used.width()
            );
            assert!(
                used.height() < 55.0,
                "{loc}: theme row should stay on one row at 900×600 (height {:.1})",
                used.height()
            );
        }
    }
    fn has_thick_stroke(out: &egui::FullOutput, min_width: f32, color: Color32) -> bool {
        out.shapes.iter().any(|cs| {
            matches!(
                &cs.shape,
                egui::Shape::Rect(r)
                    if r.stroke.width >= min_width && r.stroke.color == color
            )
        })
    }

    /// Focus visibility: a keyboard-focused primary button and link button
    /// paint a >= 2 px high-contrast ring distinct from the filled/hover look.
    #[test]
    fn focused_buttons_paint_visible_focus_ring() {
        use egui::{Event, Key, Modifiers};
        let p = theme::palette(true);
        let screen = screen(360.0, 160.0);
        for primary in [true, false] {
            let ctx = test_ctx();
            let run = |raw: RawInput| -> egui::FullOutput {
                ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        if primary {
                            let _ = primary_button(ui, &p, "Save", true);
                        } else {
                            let _ = link_button(ui, &p, "Refresh");
                        }
                    });
                })
            };
            let out = run(RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            });
            out.drop_without_applying_deltas();
            // Tab focuses the only focusable widget, then re-render with focus.
            let out = run(RawInput {
                screen_rect: Some(screen),
                events: vec![Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            });
            out.drop_without_applying_deltas();
            let out = run(RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            });
            let color = if primary { p.text } else { p.accent };
            assert!(
                has_thick_stroke(&out, 2.0, color),
                "focused {} button must paint a 2px focus ring (primary={primary})",
                if primary { "primary" } else { "link" }
            );
            out.drop_without_applying_deltas();
        }
    }

    /// Long values in info rows wrap under the label at narrow widths instead
    /// of overflowing the card (About/Scroll runtime rows).
    #[test]
    fn info_row_wraps_long_value_inside_column() {
        let ctx = test_ctx();
        let p = theme::palette(true);
        let label = "Profile";
        let value = "A very long profile name / hook error message that cannot fit on one line at 320 px width";
        for width in [320.0_f32, 587.0_f32] {
            let ((), used) = run_in_column(&ctx, width, |ui| {
                info_row(ui, &p, label, value, 12.0, 12.0);
            });
            assert!(
                used.width() <= width + 0.5,
                "info_row at {width}px overflowed to {:.1}px",
                used.width()
            );
            assert!(
                used.height() > 24.0,
                "long value must wrap onto multiple lines at {width}px (height {:.1})",
                used.height()
            );
        }
    }

    /// Modal dialogs expose the title as a Heading and the container as a
    /// Dialog to AccessKit.
    #[test]
    fn modal_dialog_exposes_dialog_and_heading_roles() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = theme::palette(true);
        theme::apply_style(&ctx, &p, true);
        // AccessKit computes incremental updates; run two passes so the modal
        // area's subtree is reported after the first pass creates the layer.
        let mut update = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen(900.0, 600.0)),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        w_modal_for_test(ui.ctx(), &p);
                    });
                },
            );
            update = out.platform_output.accesskit_update.take();
            out.drop_without_applying_deltas();
        }
        let update = update.expect("accesskit tree update");
        let has_heading = update.nodes.iter().any(|(_, node)| {
            node.role() == egui::Role::Heading && node.label() == Some("Test title")
        });
        let has_dialog = update.nodes.iter().any(|(_, node)| {
            node.role() == egui::Role::Dialog && node.label() == Some("Test title")
        });
        assert!(has_heading, "modal title must have Role::Heading");
        assert!(has_dialog, "modal container must have Role::Dialog");
    }

    fn w_modal_for_test(ctx: &egui::Context, p: &Palette) {
        modal_dialog(ctx, p, "test_modal", "Test title", 300.0, |ui| {
            ui.label("Body");
        });
    }
}
