//! Palette, bundled font setup and egui style. Dark palette is derived
//! from the web UI's CSS variables (dark bg #17181c, cards #1f2127, border
//! #2c2f37, accent #4c9aff, green #34d399, red #f87171).
//!
//! Text tokens are tuned for WCAG 2.x AA (>= 4.5:1 for small text on every
//! surface/soft-pill they are drawn on; see the `contrast` tests at the bottom).

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke,
    TextStyle, Visuals,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: Color32,
    pub sidebar: Color32,
    pub card: Color32,
    pub card_soft: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub green: Color32,
    pub green_soft: Color32,
    pub red: Color32,
    pub red_soft: Color32,
    pub amber: Color32,
    pub input: Color32,
    pub hover: Color32,
    pub toggle_off: Color32,
    pub on_accent: Color32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: Color32::from_rgb(0x17, 0x18, 0x1c),
            sidebar: Color32::from_rgb(0x12, 0x13, 0x16),
            card: Color32::from_rgb(0x1f, 0x21, 0x27),
            card_soft: Color32::from_rgb(0x26, 0x29, 0x31),
            border: Color32::from_rgb(0x2c, 0x2f, 0x37),
            border_strong: Color32::from_rgb(0x3c, 0x41, 0x4d),
            text: Color32::from_rgb(0xf2, 0xf4, 0xf7),
            muted: Color32::from_rgb(0x9a, 0xa2, 0xb1),
            // Was #6b7280 (3.33:1 on card); lightened for AA small text.
            faint: Color32::from_rgb(0x8b, 0x93, 0xa1),
            accent: Color32::from_rgb(0x4c, 0x9a, 0xff),
            accent_soft: Color32::from_rgba_unmultiplied(0x4c, 0x9a, 0xff, 36),
            green: Color32::from_rgb(0x34, 0xd3, 0x99),
            green_soft: Color32::from_rgba_unmultiplied(0x34, 0xd3, 0x99, 30),
            red: Color32::from_rgb(0xf8, 0x71, 0x71),
            red_soft: Color32::from_rgba_unmultiplied(0xf8, 0x71, 0x71, 30),
            amber: Color32::from_rgb(0xfb, 0xbf, 0x24),
            input: Color32::from_rgb(0x15, 0x16, 0x1b),
            hover: Color32::from_rgb(0x2a, 0x2e, 0x38),
            toggle_off: Color32::from_rgb(0x3a, 0x3f, 0x4b),
            on_accent: Color32::from_rgb(0x0b, 0x12, 0x20),
        }
    } else {
        Palette {
            bg: Color32::from_rgb(0xf4, 0xf5, 0xf8),
            sidebar: Color32::from_rgb(0xff, 0xff, 0xff),
            card: Color32::from_rgb(0xff, 0xff, 0xff),
            card_soft: Color32::from_rgb(0xf1, 0xf3, 0xf7),
            border: Color32::from_rgb(0xe0, 0xe4, 0xec),
            border_strong: Color32::from_rgb(0xc7, 0xcd, 0xd9),
            text: Color32::from_rgb(0x17, 0x1a, 0x20),
            muted: Color32::from_rgb(0x5c, 0x64, 0x73),
            // Was #868e9c (3.30:1 on card); darkened for AA small text.
            faint: Color32::from_rgb(0x66, 0x6d, 0x7a),
            accent: Color32::from_rgb(0x25, 0x63, 0xeb),
            accent_soft: Color32::from_rgba_unmultiplied(0x25, 0x63, 0xeb, 24),
            // Was #0e9f6e (3.39:1 on card, 3.04:1 on green_soft); darkened so
            // green status text/pills meet AA in light mode. green_soft keeps
            // the same hue so the tint matches the text token.
            green: Color32::from_rgb(0x03, 0x72, 0x52),
            green_soft: Color32::from_rgba_unmultiplied(0x03, 0x72, 0x52, 24),
            // Was #dc2626 (4.22:1 on red_soft, 4.43:1 on bg); slightly darkened.
            red: Color32::from_rgb(0xc4, 0x1f, 0x1f),
            red_soft: Color32::from_rgba_unmultiplied(0xc4, 0x1f, 0x1f, 22),
            // Was #b45309 (4.40:1 on the red_soft "safety mode" pill); slightly
            // darkened.
            amber: Color32::from_rgb(0xa5, 0x4a, 0x08),
            input: Color32::from_rgb(0xf6, 0xf7, 0xfa),
            hover: Color32::from_rgb(0xea, 0xee, 0xf5),
            toggle_off: Color32::from_rgb(0xc2, 0xc9, 0xd6),
            on_accent: Color32::from_rgb(0xff, 0xff, 0xff),
        }
    }
}

impl Palette {
    /// High-contrast palette used when Windows high-contrast mode is active:
    /// black surfaces, white/light text and a yellow accent/links. All pairs
    /// clear WCAG AA and the text tokens clear AAA (>= 7:1).
    pub fn high_contrast() -> Self {
        Self {
            bg: Color32::from_rgb(0x00, 0x00, 0x00),
            sidebar: Color32::from_rgb(0x00, 0x00, 0x00),
            card: Color32::from_rgb(0x00, 0x00, 0x00),
            card_soft: Color32::from_rgb(0x1c, 0x1c, 0x1c),
            border: Color32::from_rgb(0xff, 0xff, 0xff),
            border_strong: Color32::from_rgb(0xff, 0xff, 0xff),
            text: Color32::from_rgb(0xff, 0xff, 0xff),
            muted: Color32::from_rgb(0xf0, 0xf0, 0xf0),
            faint: Color32::from_rgb(0xd9, 0xd9, 0xd9),
            accent: Color32::from_rgb(0xff, 0xff, 0x00),
            accent_soft: Color32::from_rgb(0x33, 0x33, 0x00),
            green: Color32::from_rgb(0x66, 0xff, 0x99),
            green_soft: Color32::from_rgb(0x00, 0x33, 0x1a),
            red: Color32::from_rgb(0xff, 0x80, 0x80),
            red_soft: Color32::from_rgb(0x33, 0x00, 0x00),
            amber: Color32::from_rgb(0xff, 0xff, 0x00),
            input: Color32::from_rgb(0x00, 0x00, 0x00),
            hover: Color32::from_rgb(0x33, 0x33, 0x00),
            toggle_off: Color32::from_rgb(0x66, 0x66, 0x66),
            on_accent: Color32::from_rgb(0x00, 0x00, 0x00),
        }
    }
}

/// Build the active palette: high contrast always wins; otherwise the normal
/// light/dark palette follows the resolved dark flag.
pub fn palette_for(dark: bool, high_contrast: bool) -> Palette {
    if high_contrast {
        Palette::high_contrast()
    } else {
        palette(dark)
    }
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // egui's default families end with built-in fallbacks (Ubuntu-Light and
    // the always-on egui-icons, plus NotoEmoji-Regular/emoji-icon-font when
    // the `monochrome_emoji_fonts` feature is enabled). Keep that tail behind
    // the bundled fonts so symbols/emoji the Noto subsets omit still resolve.
    let default_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|name| name != "Ubuntu-Light")
        .collect();

    // Bundled subsets (coverage enforced by scripts/check-font-coverage.py):
    // * NotoSC / NotoSC-Bold: Noto Sans CJK SC (CJK, Latin, UI symbols).
    // * NotoDeva / NotoDeva-Bold: Noto Sans Devanagari (U+0900-097F,
    //   ZWJ/ZWNJ, dotted circle, hi.json codepoints; GSUB/GPOS kept).
    // * NotoSymbols: Noto Sans Math subset for U+21BB "↻" (Devices refresh;
    //   not in NotoSC/Ubuntu-Light/NotoEmoji/NotoSansSymbols2).
    // * NotoEmoji: Noto Emoji subset for U+1F3AE "🎮" (Game Mode status; the
    //   app does not enable egui's ~740 KB `monochrome_emoji_fonts` set).
    let bundled: [(&str, &[u8]); 6] = [
        (
            "NotoSC",
            include_bytes!("../../../../assets/fonts/NotoSansSC-Regular.ttf"),
        ),
        (
            "NotoSC-Bold",
            include_bytes!("../../../../assets/fonts/NotoSansSC-Bold.ttf"),
        ),
        (
            "NotoDeva",
            include_bytes!("../../../../assets/fonts/NotoSansDevanagari-Regular.ttf"),
        ),
        (
            "NotoDeva-Bold",
            include_bytes!("../../../../assets/fonts/NotoSansDevanagari-Bold.ttf"),
        ),
        (
            "NotoSymbols",
            include_bytes!("../../../../assets/fonts/NotoSansMath-Regular.ttf"),
        ),
        (
            "NotoEmoji",
            include_bytes!("../../../../assets/fonts/NotoEmoji-Regular.ttf"),
        ),
    ];
    for (name, bytes) in bundled {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }

    // Proportional (and button/body text): bundled fonts first, then egui's
    // default tail. NotoSC/NotoDeva win for CJK/Devanagari; Ubuntu-Light and
    // the emoji/symbol defaults still cover glyphs the subsets lack.
    let mut proportional = vec![
        "NotoSC".to_owned(),
        "NotoDeva".to_owned(),
        "NotoSymbols".to_owned(),
        "NotoEmoji".to_owned(),
        "Ubuntu-Light".to_owned(),
    ];
    proportional.extend(default_tail.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);

    // Monospace keeps egui's Hack-led default order; bundled fonts are
    // appended as Unicode fallbacks after it (Hack already covers "↻").
    let mut monospace = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    monospace.extend(
        ["NotoSC", "NotoDeva", "NotoSymbols", "NotoEmoji"]
            .into_iter()
            .map(str::to_owned),
    );
    fonts.families.insert(FontFamily::Monospace, monospace);

    // Bold family: bold weights first, then regular fallbacks, then egui's
    // default tail (egui-icons/emoji/symbols) so headings keep symbol coverage.
    let mut bold = vec![
        "NotoSC-Bold".to_owned(),
        "NotoSC".to_owned(),
        "NotoDeva-Bold".to_owned(),
        "NotoDeva".to_owned(),
        "NotoSymbols".to_owned(),
        "NotoEmoji".to_owned(),
        "Ubuntu-Light".to_owned(),
    ];
    bold.extend(default_tail);
    fonts
        .families
        .insert(FontFamily::Name("NotoSC-Bold".into()), bold);

    ctx.set_fonts(fonts);
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("NotoSC-Bold".into()))
}

pub fn regular_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn apply_style(ctx: &egui::Context, p: &Palette, dark: bool) {
    apply_style_with_high_contrast(ctx, p, dark, false);
}

/// Apply egui style/visuals, with high-contrast mode removing decorative
/// shadows and keeping built-in status colors aligned with the HC palette.
pub fn apply_style_with_high_contrast(
    ctx: &egui::Context,
    p: &Palette,
    dark: bool,
    high_contrast: bool,
) {
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.override_text_color = None;
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.window_shadow = if high_contrast {
        Shadow::NONE
    } else {
        Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 110 } else { 45 }),
        }
    };
    v.popup_shadow = if high_contrast {
        Shadow::NONE
    } else {
        Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 100 } else { 40 }),
        }
    };
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = p.input;
    v.faint_bg_color = p.card_soft;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, p.on_accent);
    if high_contrast {
        v.error_fg_color = p.red;
        v.warn_fg_color = p.amber;
    }

    v.widgets.noninteractive.bg_fill = p.card;
    v.widgets.noninteractive.weak_bg_fill = p.card;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(10);

    v.widgets.inactive.bg_fill = p.input;
    v.widgets.inactive.weak_bg_fill = p.input;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.corner_radius = CornerRadius::same(8);
    v.widgets.inactive.expansion = 0.0;

    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.corner_radius = CornerRadius::same(8);
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = p.accent_soft;
    v.widgets.active.weak_bg_fill = p.accent_soft;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.corner_radius = CornerRadius::same(8);
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = p.hover;
    v.widgets.open.weak_bg_fill = p.hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.open.corner_radius = CornerRadius::same(8);
    v.widgets.open.expansion = 0.0;

    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.interact_size = egui::vec2(42.0, 28.0);
        s.spacing.slider_width = 200.0;
        s.spacing.combo_width = 180.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.window_margin = egui::Margin::same(16);
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (TextStyle::Heading, bold_font(21.0)),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linearize(v: f64) -> f64 {
        let s = (v / 255.0).clamp(0.0, 1.0);
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance([r, g, b]: [f64; 3]) -> f64 {
        0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
    }

    fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// Unmultiplied sRGB channels of a palette token.
    fn rgb(c: Color32) -> [f64; 3] {
        let [r, g, b, _] = c.to_srgba_unmultiplied();
        [f64::from(r), f64::from(g), f64::from(b)]
    }

    /// Composite a (possibly translucent) token over an opaque background in
    /// sRGB space, matching the audit's WCAG computation for soft pills/toasts.
    fn over(fg: Color32, bg: Color32) -> [f64; 3] {
        let [fr, fg_, fb, fa] = fg.to_srgba_unmultiplied();
        let a = f64::from(fa) / 255.0;
        let base = rgb(bg);
        [
            f64::from(fr) * a + base[0] * (1.0 - a),
            f64::from(fg_) * a + base[1] * (1.0 - a),
            f64::from(fb) * a + base[2] * (1.0 - a),
        ]
    }

    fn check_scheme(scheme: &str, p: Palette) {
        // Every text token on every opaque surface it is drawn on. Small text
        // needs 4.5:1 (WCAG AA normal text); `faint` is used by 11 px `tiny`
        // and 10.5 px bold `section_label`, `red`/`amber` by 11-12 px status
        // text, so all pairs are checked at the normal-text threshold.
        let surfaces = [
            ("bg", p.bg),
            ("card", p.card),
            ("sidebar", p.sidebar),
            ("input", p.input),
            ("card_soft", p.card_soft),
        ];
        for (surface, bg) in surfaces {
            for (token, fg) in [
                ("text", p.text),
                ("muted", p.muted),
                ("faint", p.faint),
                ("accent", p.accent),
                ("green", p.green),
                ("red", p.red),
                ("amber", p.amber),
            ] {
                let r = contrast(rgb(fg), rgb(bg));
                assert!(
                    r >= 4.5,
                    "{scheme}: {token} on {surface} = {r:.2}:1 (< 4.5:1)"
                );
            }
        }

        // Accent text on accent-tinted pills/active nav: over card (white) and
        // sidebar (white); the tinted surface only appears on those two bases.
        for (surface, bg) in [("card", p.card), ("sidebar", p.sidebar)] {
            let r = contrast(rgb(p.accent), over(p.accent_soft, bg));
            assert!(
                r >= 4.5,
                "{scheme}: accent on accent_soft/{surface} = {r:.2}:1 (< 4.5:1)"
            );
        }

        // Status pills and toasts: green/red text on their soft tint over each
        // base (header on bg, card pills, sidebar/tray status, toasts on bg).
        for (surface, bg) in [("bg", p.bg), ("card", p.card), ("sidebar", p.sidebar)] {
            for (token, fg, soft) in [("green", p.green, p.green_soft), ("red", p.red, p.red_soft)]
            {
                let r = contrast(rgb(fg), over(soft, bg));
                assert!(
                    r >= 4.5,
                    "{scheme}: {token} on soft tint/{surface} = {r:.2}:1 (< 4.5:1)"
                );
            }
        }

        // "Safety mode" pill (V3 card) and status text: amber on red_soft.
        for (surface, bg) in [("bg", p.bg), ("card", p.card)] {
            let r = contrast(rgb(p.amber), over(p.red_soft, bg));
            assert!(
                r >= 4.5,
                "{scheme}: amber on red_soft/{surface} = {r:.2}:1 (< 4.5:1)"
            );
        }

        // Primary buttons and active segmented labels: on_accent on accent.
        let r = contrast(rgb(p.on_accent), rgb(p.accent));
        assert!(
            r >= 4.5,
            "{scheme}: on_accent on accent = {r:.2}:1 (< 4.5:1)"
        );
    }

    #[test]
    fn dark_palette_text_meets_wcag_aa() {
        check_scheme("dark", palette(true));
    }

    #[test]
    fn light_palette_text_meets_wcag_aa() {
        check_scheme("light", palette(false));
    }

    /// Regression pins for the tokens that used to fail the audit (UI-15):
    /// the failing pairs must clear 4.5:1 after the palette adjustment.
    #[test]
    fn previously_failing_pairs_are_fixed() {
        let d = palette(true);
        let l = palette(false);
        let cases: [(&str, f64, f64); 8] = [
            (
                "dark faint on card",
                contrast(rgb(d.faint), rgb(d.card)),
                contrast(rgb(Color32::from_rgb(0x6b, 0x72, 0x80)), rgb(d.card)),
            ),
            (
                "dark faint on bg",
                contrast(rgb(d.faint), rgb(d.bg)),
                contrast(rgb(Color32::from_rgb(0x6b, 0x72, 0x80)), rgb(d.bg)),
            ),
            (
                "light faint on card",
                contrast(rgb(l.faint), rgb(l.card)),
                contrast(rgb(Color32::from_rgb(0x86, 0x8e, 0x9c)), rgb(l.card)),
            ),
            (
                "light faint on bg",
                contrast(rgb(l.faint), rgb(l.bg)),
                contrast(rgb(Color32::from_rgb(0x86, 0x8e, 0x9c)), rgb(l.bg)),
            ),
            (
                "light green on card",
                contrast(rgb(l.green), rgb(l.card)),
                contrast(rgb(Color32::from_rgb(0x0e, 0x9f, 0x6e)), rgb(l.card)),
            ),
            (
                "light green on green_soft/card",
                contrast(rgb(l.green), over(l.green_soft, l.card)),
                contrast(
                    rgb(Color32::from_rgb(0x0e, 0x9f, 0x6e)),
                    over(
                        Color32::from_rgba_unmultiplied(0x0e, 0x9f, 0x6e, 24),
                        l.card,
                    ),
                ),
            ),
            (
                "light red on red_soft/card",
                contrast(rgb(l.red), over(l.red_soft, l.card)),
                contrast(
                    rgb(Color32::from_rgb(0xdc, 0x26, 0x26)),
                    over(
                        Color32::from_rgba_unmultiplied(0xdc, 0x26, 0x26, 22),
                        l.card,
                    ),
                ),
            ),
            (
                "light red on bg",
                contrast(rgb(l.red), rgb(l.bg)),
                contrast(rgb(Color32::from_rgb(0xdc, 0x26, 0x26)), rgb(l.bg)),
            ),
        ];
        for (label, after, before) in cases {
            assert!(
                before < 4.5,
                "{label}: expected the documented before ratio to fail AA, got {before:.2}:1"
            );
            assert!(
                after >= 4.5,
                "{label}: {after:.2}:1 (< 4.5:1) after palette fix"
            );
        }
    }
    /// High-contrast palette: black background, white text, yellow accent;
    /// existing WCAG AA helper passes and the main text tokens reach AAA.
    #[test]
    fn high_contrast_palette_is_readable_and_meets_wcag_aaa() {
        let p = Palette::high_contrast();
        assert_eq!(p.bg, Color32::BLACK);
        assert_eq!(p.card, Color32::BLACK);
        assert_eq!(p.text, Color32::WHITE);
        assert_eq!(p.accent, Color32::from_rgb(0xff, 0xff, 0x00));
        check_scheme("high_contrast", p);

        let surfaces = [
            ("bg", p.bg),
            ("card", p.card),
            ("sidebar", p.sidebar),
            ("input", p.input),
            ("card_soft", p.card_soft),
        ];
        for (surface, bg) in surfaces {
            for (token, fg) in [
                ("text", p.text),
                ("muted", p.muted),
                ("faint", p.faint),
                ("accent", p.accent),
            ] {
                let ratio = contrast(rgb(fg), rgb(bg));
                assert!(
                    ratio >= 7.0,
                    "high contrast: {token} on {surface} = {ratio:.2}:1 (< AAA 7:1)"
                );
            }
        }
    }

    /// Active palette selection: high contrast overrides both light and dark
    /// normal palettes; normal mode preserves the light/dark palettes.
    #[test]
    fn palette_for_selects_high_contrast_first() {
        assert_eq!(palette_for(false, true), Palette::high_contrast());
        assert_eq!(palette_for(true, true), Palette::high_contrast());
        assert_eq!(palette_for(false, false), palette(false));
        assert_eq!(palette_for(true, false), palette(true));
        let ctx = egui::Context::default();
        apply_style_with_high_contrast(&ctx, &Palette::high_contrast(), true, true);
    }
}
