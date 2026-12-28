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
}

const INK: Color = rgb(0x10101a);

const LIGHT: Palette = Palette {
    window: rgb(0xf7f7f9),
    sidebar: rgb(0xededf2),
    surface: rgb(0xffffff),
    raised: rgb(0xe2e2e9),
    text: rgb(0x1c1c24),
    muted: rgb(0x60606d),
    border: rgb(0xd9d9e1),
    accent: rgb(0x4f4fc9),
    on_accent: rgb(0xffffff),
    own: rgb(0xe6e6fa),
    warning: rgb(0xfdeceb),
    on_warning: rgb(0x8f1d22),
};

const DARK: Palette = Palette {
    window: rgb(0x151519),
    sidebar: rgb(0x1c1c22),
    surface: rgb(0x23232a),
    raised: rgb(0x31313b),
    text: rgb(0xececf1),
    muted: rgb(0xa0a0ae),
    border: rgb(0x34343f),
    accent: rgb(0x8585f2),
    on_accent: INK,
    own: rgb(0x2d2d52),
    warning: rgb(0x3b2023),
    on_warning: rgb(0xffb9bb),
};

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
