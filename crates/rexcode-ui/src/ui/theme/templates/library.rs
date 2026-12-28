//! The named theme library: themes saved with the preferences, found by name,
//! applied with the same undo as a template, and deleted only after asking.

use crownui::kit::dialog;
use crownui::prelude::*;

use super::super::controls::{Settings, heading, row};
use super::super::preferences::{MAX_SAVED_THEMES, Preferences, SavedTheme};
use super::super::tone;
use super::{DEFAULT_NAME, Values, apply, checked_name};
use crate::ui::accented;

fn values(theme: &SavedTheme) -> Values {
    Values {
        appearance: theme.appearance,
        accent: theme.accent,
        text_weight: theme.text_weight,
    }
}

/// Adds the current appearance. An existing name is never replaced.
fn save(preferences: &mut Preferences, name: &str) -> anyhow::Result<String> {
    let name = match name.trim() {
        "" => DEFAULT_NAME,
        name => checked_name(name)?,
    };
    let wanted = name.to_lowercase();
    anyhow::ensure!(
        !preferences
            .themes
            .iter()
            .any(|theme| theme.name.to_lowercase() == wanted),
        "{name} is already in the library"
    );
    anyhow::ensure!(
        preferences.themes.len() < MAX_SAVED_THEMES,
        "the library holds {MAX_SAVED_THEMES} themes; delete one first"
    );
    let current = Values::of(preferences);
    preferences.themes.push(SavedTheme {
        name: name.to_owned(),
        appearance: current.appearance,
        accent: current.accent,
        text_weight: current.text_weight,
    });
    Ok(name.to_owned())
}

fn matching(themes: &[SavedTheme], query: &str) -> Vec<SavedTheme> {
    let query = query.trim().to_lowercase();
    themes
        .iter()
        .filter(|theme| theme.name.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

fn entry(
    settings: &Settings,
    theme: SavedTheme,
    notice: Signal<String>,
    doomed: Signal<String>,
    confirming: Signal<bool>,
) -> impl View + use<> {
    let look = settings.look;
    let watched = settings.clone();
    let settings = settings.clone();
    let worn = values(&theme);
    let name = theme.name;
    let (title, applied, deleted) = (name.clone(), name.clone(), name.clone());
    hstack((
        text(bind(move |rt| {
            if watched.watched(rt, Values::of) == worn {
                format!("{title} · In use")
            } else {
                title.clone()
            }
        }))
        .flex_1()
        .min_w(0.0),
        button("Use")
            .label(format!("Use {name}"))
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| {
                let message = apply(cx, &settings, &applied, worn);
                notice.set(cx, message);
            }),
        button("Delete")
            .label(format!("Delete {name}"))
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| {
                doomed.set(cx, deleted.clone());
                confirming.set(cx, true);
            }),
    ))
    .items_center()
    .gap(4.0)
}

fn confirmation(
    settings: &Settings,
    notice: Signal<String>,
    doomed: Signal<String>,
    confirming: Signal<bool>,
) -> impl View + use<> {
    let look = settings.look;
    let settings = settings.clone();
    dialog(confirming, move || {
        let settings = settings.clone();
        component(move |cx| {
            let name = doomed.with_untracked(cx, Clone::clone);
            vstack((
                text(format!("Delete “{name}”?"))
                    .role(Role::Heading)
                    .font_semibold(),
                text("It is removed from your library. The appearance in use stays as it is."),
                row((
                    // First, so that it is where the keyboard starts.
                    button("Cancel")
                        .label("Cancel deletion")
                        .bg(tone(look, |p| p.raised))
                        .on_click(move |cx, _| confirming.set(cx, false)),
                    accented(button("Delete theme"), look).on_click(move |cx, _| {
                        confirming.set(cx, false);
                        settings.change(cx, |p| p.themes.retain(|theme| theme.name != name));
                        notice.set(cx, format!("Deleted {name}"));
                    }),
                )),
            ))
            .items_stretch()
            .w(320.0)
            .gap(12.0)
        })
    })
}

/// The library controls. `name` is the template's name field.
pub(super) fn section(
    settings: &Settings,
    name: Signal<String>,
    notice: Signal<String>,
) -> impl View + use<> {
    let settings = settings.clone();
    component(move |cx| {
        let look = settings.look;
        let query = cx.signal(String::new());
        let doomed = cx.signal(String::new());
        let confirming = cx.signal(false);
        let keep = {
            let settings = settings.clone();
            move |cx: &mut Cx| {
                let typed = name.with_untracked(cx, Clone::clone);
                let mut result = Ok(String::new());
                settings.change(cx, |p| result = save(p, &typed));
                let message = match result {
                    Ok(saved) => format!("Added {saved} to the library"),
                    Err(error) => format!("Not saved: {error}"),
                };
                notice.set(cx, message);
            }
        };
        let question = confirmation(&settings, notice, doomed, confirming);
        let listed = settings.clone();
        let shown = settings.clone();
        let entries = keyed(
            move |rt| {
                let themes = listed.watched(rt, |p| p.themes.clone());
                let found = query.with(rt, |query| matching(&themes, query));
                (themes.is_empty(), found)
            },
            move |_, (none, found): (bool, Vec<SavedTheme>)| {
                if found.is_empty() {
                    let message = if none {
                        "No saved themes yet"
                    } else {
                        "No saved theme matches"
                    };
                    return text(message).text_size(11.0).boxed();
                }
                let rows: Vec<_> = found
                    .into_iter()
                    .map(|theme| entry(&shown, theme, notice, doomed, confirming))
                    .collect();
                vstack(rows).items_stretch().gap(4.0).boxed()
            },
        )
        .items_stretch()
        .flex_col();
        vstack((
            heading(look, "Theme library"),
            button("Save to library")
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| keep(cx)),
            text_field(query, "Search saved themes")
                .label("Search saved themes")
                .min_w(0.0),
            entries,
            question,
        ))
        .items_stretch()
        .gap(4.0)
    })
}
