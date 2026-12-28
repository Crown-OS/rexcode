//! The choice of an installed font family, with a search.

use std::rc::Rc;

use crownui::prelude::*;

use super::controls::Settings;
use super::fonts::Family;
use super::preferences::Preferences;
use super::typography::sized;
use super::{palette, tone};

/// The most families listed at once. A search reaches the rest.
const LISTED: usize = 40;

#[derive(Clone, Copy)]
pub(super) enum Slot {
    Interface,
    Code,
}

impl Slot {
    fn title(self) -> &'static str {
        match self {
            Self::Interface => "Interface font",
            Self::Code => "Code font",
        }
    }

    fn get(self, preferences: &Preferences) -> Option<&str> {
        match self {
            Self::Interface => preferences.interface_font.as_deref(),
            Self::Code => preferences.code_font.as_deref(),
        }
    }

    fn set(self, preferences: &mut Preferences, family: Option<String>) {
        match self {
            Self::Interface => preferences.interface_font = family,
            Self::Code => preferences.code_font = family,
        }
    }

    /// Code is only set in monospaced families.
    fn offers(self, family: &Family) -> bool {
        match self {
            Self::Interface => true,
            Self::Code => family.monospace,
        }
    }
}

/// A button naming the current font, which unfolds the list to choose from.
pub(super) fn font(settings: &Settings, slot: Slot) -> impl View + use<> {
    let settings = settings.clone();
    component(move |cx| {
        let open = cx.signal(false);
        let preferences = settings.preferences;
        let look = settings.look;
        let current = move |rt: &mut Runtime| {
            preferences.with(rt, |p| {
                format!("{}: {}", slot.title(), slot.get(p).unwrap_or("Default"))
            })
        };
        let unfolded = keyed(
            move |rt| open.get(rt),
            move |_, shown| {
                if shown {
                    choices(settings.clone(), slot).boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            },
        );
        vstack((
            button(bind(current))
                .label(bind(current))
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    let shown = open.with_untracked(cx, |shown| *shown);
                    open.set(cx, !shown);
                }),
            unfolded,
        ))
        .items_stretch()
        .gap(4.0)
    })
}

/// The search field and the families that match it.
fn choices(settings: Settings, slot: Slot) -> impl View {
    component(move |cx| {
        let query = cx.signal(String::new());
        // Read from disk when a list is first opened, not at launch.
        let families = settings.families(cx);
        let look = settings.look;
        let matches = keyed(
            move |rt| {
                (
                    query.with(rt, |q| q.trim().to_lowercase()),
                    families.with(rt, Option::is_some),
                )
            },
            move |cx, (needle, _): (String, bool)| match families.with_untracked(cx, Clone::clone) {
                Some(found) => list(&settings, slot, &found, &needle).boxed(),
                None => text("Loading fonts…").boxed(),
            },
        );
        vstack((
            text_field(query, "Search fonts")
                .label("Search fonts")
                .min_w(0.0)
                .bg(tone(look, |p| p.surface)),
            matches,
        ))
        .items_stretch()
        .gap(4.0)
    })
}

fn list(
    settings: &Settings,
    slot: Slot,
    families: &Rc<[Family]>,
    needle: &str,
) -> impl View + use<> {
    let mut matching = families
        .iter()
        .filter(|family| slot.offers(family) && family.name.to_lowercase().contains(needle));
    let mut rows = vec![option(settings, slot, None)];
    rows.extend(
        matching
            .by_ref()
            .take(LISTED)
            .map(|family| option(settings, slot, Some(family.name.clone()))),
    );
    let more = matching.count();
    let note = if more > 0 {
        format!("{more} more. Search to narrow the list.")
    } else if rows.len() == 1 {
        "No matching fonts".to_owned()
    } else {
        String::new()
    };
    vstack((
        vstack(rows).items_stretch().gap(2.0),
        text(note)
            .text_size(sized(11.0))
            .text_color(tone(settings.look, |p| p.muted)),
    ))
    .items_stretch()
    .gap(4.0)
}

/// One family, or the default for `None`.
fn option(settings: &Settings, slot: Slot, family: Option<String>) -> impl View + use<> {
    let settings = settings.clone();
    let preferences = settings.preferences;
    let look = settings.look;
    let name = family.clone().unwrap_or_else(|| "Default".to_owned());
    let label = format!("Use {name} as {}", slot.title().to_lowercase());
    let chosen = {
        let family = family.clone();
        move |rt: &mut Runtime| preferences.with(rt, |p| slot.get(p) == family.as_deref())
    };
    let (named, filled, inked) = (chosen.clone(), chosen.clone(), chosen);
    button(name)
        .label(bind(move |rt| {
            if named(rt) {
                format!("{label}, selected")
            } else {
                label.clone()
            }
        }))
        .justify_start()
        .bg(bind(move |rt| {
            let palette = palette(look.get(rt));
            if filled(rt) {
                palette.accent
            } else {
                palette.raised
            }
        }))
        .text_color(bind(move |rt| {
            let palette = palette(look.get(rt));
            if inked(rt) {
                palette.on_accent
            } else {
                palette.text
            }
        }))
        .on_click(move |cx, _| settings.change(cx, |p| slot.set(p, family.clone())))
}
