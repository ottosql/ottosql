//! Design tokens from `design/connection-screen.html`, mapped onto egui.
//! Cool slate neutrals, one amber action color; driver and environment hues
//! are semantic. Inter for UI by default (Settings picks another), JetBrains
//! Mono for labels and SQL.

use std::sync::Arc;

use egui::epaint::{FontColorTransferFunction, Shadow};
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Style, TextStyle, Theme,
    ThemePreference, Visuals, vec2,
};

use crate::model::Environment;

/// The family names and primary actions are drawn in: the interface's font at SemiBold.
pub(crate) const SEMIBOLD: &str = "interface-semibold";

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub panel: Color32,
    pub hov: Color32,
    /// Every other row of the data table, when striped: fainter than `hov`.
    pub stripe: Color32,
    pub fg: Color32,
    pub muted: Color32,
    /// Words on the strip's Where and Insert, a step darker than `muted`:
    /// thinner than an icon's lines, words in `muted` read lighter than the
    /// icons beside them (design/strip-words.html, 3, picked 2026-11-14).
    pub muted_text: Color32,
    pub faint: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    pub accent_tint: Color32,
    pub ok: Color32,
    pub ok_tint: Color32,
    pub err: Color32,
    pub err_tint: Color32,
    pub drv_pg: Color32,
    pub drv_my: Color32,
    pub env_local: (Color32, Color32),
    pub env_dev: (Color32, Color32),
    pub env_stg: (Color32, Color32),
    pub env_prod: (Color32, Color32),
    /// The tables list's icons, a colour for each kind
    /// (design/list-icon-colors.html, picked 2026-12-12): tables, views,
    /// functions and procedures, sequences.
    pub kind_table: Color32,
    pub kind_view: Color32,
    pub kind_code: Color32,
    pub kind_sequence: Color32,
    pub shadow: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn tint(rgb: u32, alpha: f32) -> Color32 {
    let [r, g, b, _] = hex(rgb).to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (alpha * 255.0).round() as u8)
}

impl Palette {
    pub fn light() -> Self {
        Self {
            bg: hex(0xE8ECF1),
            surface: hex(0xFFFFFF),
            panel: hex(0xF2F5F9),
            hov: hex(0xEAEFF5),
            stripe: hex(0xF6F8FB),
            fg: hex(0x1A2530),
            muted: hex(0x5D6E7E),
            muted_text: hex(0x495867),
            faint: hex(0x8A98A6),
            border: hex(0xDFE5EC),
            border_strong: hex(0xC7D0DB),
            accent: hex(0x8F5407),
            accent_ink: hex(0xFFFFFF),
            accent_tint: hex(0xF6EAD8),
            ok: hex(0x1D7A45),
            ok_tint: hex(0xE3F3E9),
            err: hex(0xC2331F),
            err_tint: hex(0xFBEAE7),
            drv_pg: hex(0x2F5F8A),
            drv_my: hex(0x0E7490),
            env_local: (hex(0x1D7A45), hex(0xE4F3EA)),
            env_dev: (hex(0x2C5FD8), hex(0xE8EEFB)),
            env_stg: (hex(0x96630A), hex(0xF7EEDD)),
            env_prod: (hex(0xC2331F), hex(0xF9E8E6)),
            kind_table: hex(0x3A88C0),
            kind_view: hex(0x1E7F6E),
            kind_code: hex(0x6D4AA8),
            kind_sequence: hex(0xC2331F),
            shadow: tint(0x101828, 0.14),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: hex(0x0B1016),
            surface: hex(0x141E28),
            panel: hex(0x0F1822),
            hov: hex(0x1C2733),
            stripe: hex(0x192430),
            fg: hex(0xE7EDF4),
            muted: hex(0x93A2B1),
            muted_text: hex(0xACB8C5),
            faint: hex(0x66768A),
            border: hex(0x223040),
            border_strong: hex(0x31425A),
            accent: hex(0xE8A33D),
            accent_ink: hex(0x231604),
            accent_tint: tint(0xE8A33D, 0.14),
            ok: hex(0x55C384),
            ok_tint: tint(0x55C384, 0.14),
            err: hex(0xF07F72),
            err_tint: tint(0xF07F72, 0.13),
            drv_pg: hex(0x7FA8CC),
            drv_my: hex(0x56B4C7),
            env_local: (hex(0x6FCF97), tint(0x6FCF97, 0.14)),
            env_dev: (hex(0x7A9BE8), tint(0x7A9BE8, 0.14)),
            env_stg: (hex(0xD9A13B), tint(0xD9A13B, 0.15)),
            env_prod: (hex(0xF07F72), tint(0xF07F72, 0.14)),
            kind_table: hex(0x8CC5EC),
            kind_view: hex(0x5CC7B0),
            kind_code: hex(0xB49CE6),
            kind_sequence: hex(0xF07F72),
            shadow: tint(0x000000, 0.45),
        }
    }

    pub fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Light => Self::light(),
            Theme::Dark => Self::dark(),
        }
    }

    pub fn of(ctx: &egui::Context) -> Self {
        Self::for_theme(ctx.theme())
    }

    /// (text color, background tint)
    pub fn env(&self, env: Environment) -> (Color32, Color32) {
        match env {
            Environment::Local => self.env_local,
            Environment::Dev => self.env_dev,
            Environment::Staging => self.env_stg,
            Environment::Prod => self.env_prod,
        }
    }
}

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// How dark each letter's soft edges are drawn in the light theme: a little
/// darker than egui's own rasterizer leaves them (a gamma of 0.7), so text
/// reads as firmly as in apps whose letters macOS's Core Graphics draws (C in
/// design/lilex-text-weight, picked 2026-12-11). The dark theme keeps egui's,
/// which fills them out further. If light text ever needs more, D on that page
/// is `TwoCoverageMinusCoverageSq` here, as the dark theme draws: it measured
/// closest to the GPUI-built tool compared, and C was preferred.
const LIGHT_TEXT_EDGES: FontColorTransferFunction = FontColorTransferFunction::Gamma(0.7);

/// Installs fonts and both themes' styles, then follows the OS appearance.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
    // Fonts the user picks for the data table and the editor (see `fonts`).
    ctx.add_font_provider(crate::fonts::library().clone());
    for theme in [Theme::Light, Theme::Dark] {
        let palette = Palette::for_theme(theme);
        ctx.style_mut_of(theme, |style| apply(style, &palette, theme));
    }
    ctx.set_theme(ThemePreference::System);
    // Text sizes change in Settings only, not with ⌘+ / ⌘− (decided 2026-10-24).
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

/// Keyboard symbols a font lacks (IBM Plex and Lilex have no ⌘ or ⌥): ⌘
/// comes from egui's icon font, and ⇧ ⌥ ⌃ ⌫ ⌦ ⎋ ⇥ ✕ from a copy of
/// JetBrains Mono, which has them all. (Its own ⌘ is
/// drawn at lowercase height, so the copy comes after egui's fonts.) The copy
/// is scaled and nudged down so its ⇧ stands as tall as that ⌘, top and
/// bottom, measured at 2x. Hack, which draws ⇧ small, comes last. Decided
/// 2026-10-25.
const KEY_SYMBOLS: &str = "key-symbols";
const KEY_SYMBOL_SCALE: f32 = 1.14;
const KEY_SYMBOL_DROP: f32 = 0.06;

/// The interface's fonts: Inter for text, JetBrains Mono for labels, then
/// egui's bundled fonts and JetBrains Mono for symbols they lack. Each bundled font
/// is one variable file, set to a weight as `fonts` sets it, under the name
/// it gives that weight, so the defaults picked in Settings change nothing.
pub fn font_definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let faces: [(&str, &'static [u8]); 5] = [
        // The interface's and the data table's font by default.
        ("inter", include_bytes!("../assets/fonts/Inter-Variable.ttf")),
        ("plex-sans", include_bytes!("../assets/fonts/IBMPlexSans-Variable.ttf")),
        ("plex-mono", include_bytes!("../assets/fonts/IBMPlexMono-Variable.ttf")),
        // The labels' font by default, and the source of key symbols.
        ("jetbrains-mono", include_bytes!("../assets/fonts/JetBrainsMonoNL-Variable.ttf")),
        // The query editor's font by default.
        ("lilex", include_bytes!("../assets/fonts/Lilex-Variable.ttf")),
    ];
    for (name, bytes) in faces {
        defs.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let at = |key: &str, weight: u16| crate::fonts::varied((*defs.font_data[key]).clone(), weight);
    let (regular, semibold, labels) = (at("inter", 400), at("inter", 600), at("jetbrains-mono", 400));
    for (name, data) in [("inter@400", regular), ("inter@600", semibold), ("jetbrains-mono@400", labels)] {
        defs.font_data.insert(name.to_owned(), Arc::new(data));
    }
    let mut keys = (*defs.font_data["jetbrains-mono"]).clone();
    keys.tweak.scale = KEY_SYMBOL_SCALE;
    keys.tweak.y_offset_factor = KEY_SYMBOL_DROP;
    defs.font_data.insert(KEY_SYMBOLS.to_owned(), Arc::new(keys));
    let mut fallbacks = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fallbacks.push(KEY_SYMBOLS.into());
    fallbacks.push("Hack".into());
    let family = |first: &str| {
        let mut fonts = vec![first.to_owned()];
        fonts.extend(fallbacks.iter().cloned());
        fonts
    };
    defs.families.insert(FontFamily::Proportional, family("inter@400"));
    defs.families.insert(FontFamily::Monospace, family("jetbrains-mono@400"));
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), family("inter@600"));
    defs
}

fn apply(style: &mut Style, p: &Palette, theme: Theme) {
    style.text_styles = [
        (TextStyle::Heading, semibold(15.0)),
        (TextStyle::Body, sans(13.0)),
        (TextStyle::Button, sans(12.5)),
        (TextStyle::Small, sans(11.0)),
        (TextStyle::Monospace, mono(12.5)),
    ]
    .into();

    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(8.0, 6.0);
    spacing.button_padding = vec2(12.0, 6.0);
    spacing.interact_size.y = 30.0;
    spacing.icon_width = 15.0;
    spacing.icon_width_inner = 9.0;
    spacing.icon_spacing = 7.0;
    spacing.menu_margin = egui::Margin::same(6);

    let mut v = match theme {
        Theme::Light => Visuals::light(),
        Theme::Dark => Visuals::dark(),
    };
    if theme == Theme::Light {
        v.text_options.color_transfer_function = LIGHT_TEXT_EDGES;
    }
    v.panel_fill = p.surface;
    v.window_fill = p.surface;
    v.extreme_bg_color = p.surface;
    v.text_edit_bg_color = Some(p.surface);
    v.faint_bg_color = p.panel;
    v.code_bg_color = p.panel;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.err;
    v.warn_fg_color = p.env_stg.0;
    v.weak_text_color = Some(p.muted);
    v.selection.bg_fill = p.accent.gamma_multiply(0.28);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.text_cursor.stroke = Stroke::new(1.5, p.accent);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0, p.border_strong);
    v.window_shadow = Shadow { offset: [0, 12], blur: 32, spread: 0, color: p.shadow };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 16, spread: 0, color: p.shadow };

    let radius = CornerRadius::same(7);
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.fg);
    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.corner_radius = radius;
    for (state, fill, stroke) in [
        (&mut w.inactive, p.surface, p.border_strong),
        (&mut w.hovered, p.hov, p.border_strong),
        (&mut w.active, p.hov, p.accent),
        (&mut w.open, p.hov, p.border_strong),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, stroke);
        state.fg_stroke = Stroke::new(1.0, p.fg);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    style.visuals = v;
}

#[cfg(test)]
mod tests {
    use skrifa::{FontRef, MetadataProvider};

    use super::*;

    /// UI-16: the light theme's letters have their soft edges a little darker
    /// (C); the dark theme's are egui's own.
    #[test]
    fn the_light_theme_draws_letters_edges_a_little_darker() {
        let edges = |theme| {
            let mut style = Style::default();
            apply(&mut style, &Palette::for_theme(theme), theme);
            style.visuals.text_options.color_transfer_function
        };
        assert_eq!(edges(Theme::Light), FontColorTransferFunction::Gamma(0.7));
        assert_eq!(edges(Theme::Dark), FontColorTransferFunction::DARK_MODE_DEFAULT);
    }

    /// UI-4: every symbol a shortcut label can show is in a bundled font, in
    /// the interface's own fallback chain, so none depends on the OS.
    #[test]
    fn keyboard_symbols_are_all_bundled() {
        let defs = font_definitions();
        for family in [FontFamily::Proportional, FontFamily::Monospace, FontFamily::Name(SEMIBOLD.into())] {
            let fonts: Vec<FontRef> = defs.families[&family]
                .iter()
                .filter_map(|name| defs.font_data.get(name))
                .filter_map(|data| FontRef::from_index((*data.font).as_ref(), data.index).ok())
                .collect();
            for symbol in ['⌘', '⇧', '⌥', '⌃', '⌫', '⌦', '⎋', '⇥', '↩'] {
                assert!(fonts.iter().any(|f| f.charmap().map(symbol).is_some()), "{symbol} in {family:?}");
            }
        }
    }
}
