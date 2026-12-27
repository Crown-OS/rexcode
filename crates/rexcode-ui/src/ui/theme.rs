//! Light and dark colors. Views bind to the window's color scheme.

use crownui::prelude::*;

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
    on_accent: rgb(0x10101a),
    own: rgb(0x2d2d52),
    warning: rgb(0x3b2023),
    on_warning: rgb(0xffb9bb),
};

pub(super) fn palette(scheme: ColorScheme) -> &'static Palette {
    match scheme {
        ColorScheme::Dark => &DARK,
        _ => &LIGHT,
    }
}

/// A color that follows the color scheme.
pub(super) fn tone(
    scheme: Signal<ColorScheme>,
    pick: fn(&Palette) -> Color,
) -> impl IntoProp<Color> {
    bind(move |runtime| pick(palette(scheme.get(runtime))))
}
