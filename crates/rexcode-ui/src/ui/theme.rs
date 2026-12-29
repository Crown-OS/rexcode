//! Colors and text weight. Views bind to the window's [`Look`].

pub(super) mod controls;
mod fonts;
mod pickers;
pub(super) mod preferences;
mod templates;
pub(super) mod typography;

use crownui::prelude::*;

/// What the user's preferences currently resolve to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Look {
    pub hide_emails: bool,
    pub scheme: ColorScheme,
    /// Replaces the accent of the scheme's palette.
    pub accent: Option<(preferences::Accent, bool)>,
    pub weight: preferences::TextWeight,
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub window: Color,
    pub sidebar: Color,
    pub surface: Color,
    pub raised: Color,
    pub text: Color,
    pub muted: Color,
    pub border: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub own: Color,
    pub warning: Color,
    pub on_warning: Color,
    /// The message composer's fill.
    pub composer: Color,
    /// The hairline around the composer.
    pub composer_edge: Color,
    /// Text fainter than `muted`, for hints and placeholders.
    pub tertiary: Color,
}

/// Dark text for a chosen accent that is too light for white.
const INK: Color = rgb(0x0b0b0c);

// Zeron's light and dark themes. Rexcode paints opaque colors, so each
// translucent Zeron token is blended here over what it sits on.
const LIGHT: Palette = Palette {
    window: rgb(0xf6f6f7),
    sidebar: rgb(0xebebec),
    surface: rgb(0xfafafb),
    raised: rgb(0xe5e5e6),
    text: rgb(0x1b1b1d),
    muted: rgb(0x545456),
    border: rgb(0xd3d3d4),
    accent: rgb(0x7a55c4),
    on_accent: WHITE,
    own: rgb(0xe9e9ea),
    warning: rgb(0xf4e7e7),
    on_warning: rgb(0xc54744),
    composer: rgb(0xffffff),
    composer_edge: rgb(0xe7e9eb),
    tertiary: rgb(0x6a6a6b),
};

const DARK: Palette = Palette {
    window: rgb(0x0e0e10),
    sidebar: rgb(0x151517),
    surface: rgb(0x151517),
    raised: rgb(0x2d2d2f),
    text: rgb(0xededef),
    muted: rgb(0x949496),
    border: rgb(0x232325),
    accent: rgb(0x9277b0),
    on_accent: WHITE,
    own: rgb(0x212123),
    warning: rgb(0x312020),
    on_warning: rgb(0xffada6),
    composer: rgb(0x131315),
    composer_edge: rgb(0x232325),
    tertiary: rgb(0x6c6c6e),
};

/// Keep kit popovers, fields and native glyphs on the workspace palette.
pub(super) fn widgets(look: Look) -> crownui::kit::Theme {
    use crownui::kit::Theme;
    let mut theme = match look.scheme {
        ColorScheme::Dark => Theme::dark(),
        _ => Theme::light(),
    };
    let p = palette(look);
    theme.text.body = p.text;
    theme.text.primary = p.text;
    theme.text.icon = p.text;
    theme.text.icon_muted = p.muted;
    theme.text.muted = p.muted;
    theme.menu.bg = p.surface;
    theme.menu.border = p.border;
    theme.menu.text = p.text;
    theme.menu.shortcut_text = p.muted;
    theme.menu.header_text = p.muted;
    theme.menu.separator = p.border;
    theme.menu.selected_bg = p.raised;
    theme.menu.selected_border = p.border;
    theme.menu.selected_text = p.text;
    theme
}

pub(super) fn palette(look: Look) -> Palette {
    let mut palette = match look.scheme {
        ColorScheme::Dark => DARK,
        _ => LIGHT,
    };
    if let Some((accent, dark_text)) = look.accent {
        palette.accent = rgb(accent.rgb());
        palette.on_accent = if dark_text { INK } else { WHITE };
    }
    palette
}

/// A color that follows the look.
pub(super) fn tone(look: Signal<Look>, pick: fn(&Palette) -> Color) -> impl IntoProp<Color> {
    bind(move |runtime| pick(&palette(look.get(runtime))))
}

#[cfg(test)]
mod tests {
    use super::preferences::{Accent, TextWeight};
    use super::*;

    fn look(scheme: ColorScheme, accent: Option<Accent>) -> Look {
        Look {
            hide_emails: false,
            scheme,
            accent: accent.map(|accent| (accent, accent.takes_dark_text())),
            weight: TextWeight::Regular,
        }
    }

    fn bytes(color: Color) -> u32 {
        let [r, g, b, a] = color.to_rgba8();
        assert_eq!(a, u8::MAX, "palette colors are opaque");
        u32::from_be_bytes([0, r, g, b])
    }

    /// WCAG contrast of two opaque colors.
    fn contrast(one: Color, other: Color) -> f32 {
        let luminance = |color: Color| {
            let [r, g, b] = [color.r, color.g, color.b].map(|value| {
                if value <= 0.040_45 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (one, other) = (luminance(one), luminance(other));
        (one.max(other) + 0.05) / (one.min(other) + 0.05)
    }

    #[test]
    fn dialogs_and_the_workspace_resolve_the_same_scheme() {
        for scheme in [ColorScheme::Light, ColorScheme::Dark] {
            let current = look(scheme, None);
            let kit = widgets(current);
            let colors = palette(current);
            assert!(kit.menu.bg == colors.surface && kit.text.body == colors.text);
            assert!(kit.menu.selected_text == colors.text && kit.menu.selected_bg == colors.raised);
        }
    }

    #[test]
    fn dark_matches_the_reference() {
        let dark = palette(look(ColorScheme::Dark, None));
        assert_eq!(bytes(dark.window), 0x0e0e10);
        assert_eq!(bytes(dark.sidebar), 0x151517);
        assert_eq!(bytes(dark.surface), 0x151517);
        assert_eq!(bytes(dark.composer), 0x131315);
        assert_eq!(bytes(dark.border), 0x232325);
        assert_eq!(bytes(dark.composer_edge), 0x232325);
        assert_eq!(bytes(dark.text), 0xededef);
        assert_eq!(bytes(dark.accent), 0x9277b0);
        assert_eq!(bytes(dark.own), 0x212123);
    }

    #[test]
    fn light_is_the_zeron_counterpart() {
        let light = palette(look(ColorScheme::Light, None));
        assert_eq!(bytes(light.window), 0xf6f6f7);
        assert_eq!(bytes(light.composer), 0xffffff);
        assert_eq!(bytes(light.text), 0x1b1b1d);
        assert_eq!(bytes(light.accent), 0x7a55c4);
        assert_eq!(bytes(light.own), 0xe9e9ea);
    }

    #[test]
    fn text_stays_readable_on_every_fill() {
        for scheme in [ColorScheme::Light, ColorScheme::Dark] {
            let p = palette(look(scheme, None));
            for fill in [p.window, p.sidebar, p.surface, p.raised, p.own, p.composer] {
                assert!(contrast(p.text, fill) >= 7.0);
                assert!(contrast(p.muted, fill) >= 4.4);
            }
            assert!(contrast(p.on_warning, p.warning) >= 3.9);
            assert!(contrast(p.on_accent, p.accent) >= 3.5);
        }
    }

    #[test]
    fn a_chosen_accent_replaces_only_the_accent() {
        for scheme in [ColorScheme::Light, ColorScheme::Dark] {
            let plain = palette(look(scheme, None));
            for (chosen, ink) in [(0xffee00, INK), (0x001a66, WHITE)] {
                let custom = palette(look(scheme, Some(Accent::preset(chosen))));
                assert_eq!(bytes(custom.accent), chosen);
                assert_eq!(custom.on_accent, ink);
                assert_eq!(custom.own, plain.own);
                assert_eq!(custom.window, plain.window);
            }
        }
    }
}
