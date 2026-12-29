//! Font families, text size and motion. They are provided to the whole view
//! tree, so that a view follows them without being handed a signal. Without a
//! provider, everything resolves to the defaults.

use crownui::ext::{Modifier, StyleProp};
use crownui::prelude::*;

use super::preferences::{Preferences, TextSize};

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Typography {
    size: TextSize,
    code_size: Option<u8>,
    conversation_width: Option<u16>,
    interface: Option<String>,
    code: Option<String>,
    reduce_motion: bool,
}

impl From<&Preferences> for Typography {
    fn from(preferences: &Preferences) -> Self {
        Self {
            size: preferences.text_size,
            code_size: preferences.code_size,
            conversation_width: preferences.conversation_width,
            interface: preferences.interface_font.clone(),
            code: preferences.code_font.clone(),
            reduce_motion: preferences.reduce_motion,
        }
    }
}

/// A font size designed as `base`, at the chosen text size.
pub(in crate::ui) fn sized(base: f32) -> impl IntoProp<f32> {
    bind(move |runtime| {
        let scale = runtime
            .environment::<Typography>()
            .map_or(1.0, |shown| shown.with(runtime, |t| t.size.scale()));
        base * scale
    })
}

// Keep diff glyphs inside the fixed-height virtual rows at every interface scale.
pub(in crate::ui) fn code_size() -> impl IntoProp<f32> {
    bind(|rt| {
        let size = rt
            .environment::<Typography>()
            .and_then(|s| s.with(rt, |t| t.code_size));
        f32::from(size.unwrap_or(13).clamp(10, 16))
    })
}
pub(in crate::ui) fn conversation_width() -> impl IntoProp<f32> {
    bind(|rt| {
        let width = rt
            .environment::<Typography>()
            .and_then(|s| s.with(rt, |t| t.conversation_width));
        f32::from(width.unwrap_or(660).clamp(560, 1200))
    })
}

fn family(pick: fn(&Typography) -> &Option<String>, fallback: &'static str) -> Modifier {
    Modifier::Bound(Box::new(move |runtime| {
        let chosen = runtime
            .environment::<Typography>()
            .and_then(|shown| shown.with(runtime, |t| pick(t).clone()));
        // A style cannot be unset, so the default is named too.
        StyleProp::FontFamily(chosen.unwrap_or_else(|| fallback.to_owned()))
    }))
}

/// The interface font, or `fallback` while none is chosen. An empty fallback
/// leaves the choice to the text system.
pub(in crate::ui) fn interface_font(fallback: &'static str) -> Modifier {
    family(|t| &t.interface, fallback)
}

pub(in crate::ui) fn code_font() -> Modifier {
    family(|t| &t.code, "Geist Mono")
}

/// Whether motion is reduced. Ask while building a view: event handlers do not
/// run inside the view's scope.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Motion(Option<Signal<Typography>>);

impl Motion {
    pub fn of(cx: &mut Cx) -> Self {
        Self(cx.environment::<Typography>())
    }

    pub fn reduced(self, cx: &mut Cx) -> bool {
        self.0
            .is_some_and(|shown| shown.with_untracked(cx, |t| t.reduce_motion))
    }

    /// Makes `change`, without animating what follows from it if motion is
    /// reduced.
    pub fn apply(self, cx: &mut Cx, change: impl FnOnce(&mut Cx)) {
        if self.reduced(cx) {
            cx.with_animation(Curve::linear(0), change);
        } else {
            change(cx);
        }
    }
}
