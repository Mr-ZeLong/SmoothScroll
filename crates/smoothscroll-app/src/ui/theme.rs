//! Palette, bundled font setup and egui style. Dark palette is derived
//! from the web UI's CSS variables (dark bg #17181c, cards #1f2127, border
//! #2c2f37, accent #4c9aff, green #34d399, red #f87171).

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke,
    TextStyle, Visuals,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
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
            faint: Color32::from_rgb(0x6b, 0x72, 0x80),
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
            faint: Color32::from_rgb(0x86, 0x8e, 0x9c),
            accent: Color32::from_rgb(0x25, 0x63, 0xeb),
            accent_soft: Color32::from_rgba_unmultiplied(0x25, 0x63, 0xeb, 24),
            green: Color32::from_rgb(0x0e, 0x9f, 0x6e),
            green_soft: Color32::from_rgba_unmultiplied(0x0e, 0x9f, 0x6e, 24),
            red: Color32::from_rgb(0xdc, 0x26, 0x26),
            red_soft: Color32::from_rgba_unmultiplied(0xdc, 0x26, 0x26, 22),
            amber: Color32::from_rgb(0xb4, 0x53, 0x09),
            input: Color32::from_rgb(0xf6, 0xf7, 0xfa),
            hover: Color32::from_rgb(0xea, 0xee, 0xf5),
            toggle_off: Color32::from_rgb(0xc2, 0xc9, 0xd6),
            on_accent: Color32::from_rgb(0xff, 0xff, 0xff),
        }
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
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 45 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 100 } else { 40 }),
    };
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = p.input;
    v.faint_bg_color = p.card_soft;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0, p.on_accent);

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
