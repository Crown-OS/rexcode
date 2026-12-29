//! Resolves the preferences into a [`Look`] and draws the controls for them.

pub(in crate::ui) mod search;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use crownui::ext::{Modifier, StyleProp, TextStyle};
use crownui::kit::provide_configured_theme;
use crownui::prelude::*;

use super::fonts::{self, Family};
use super::pickers::{self, Slot};
use super::preferences::{Accent, Appearance, Preferences, Store, TextSize, TextWeight};
use super::typography::{Typography, sized};
use super::{Look, palette, templates, tone};
use crate::ui::accented;

const ACCENTS: [[(&str, Option<Accent>); 3]; 2] = [
    [
        ("Default", None),
        ("Blue", Some(Accent::preset(0x1d6fd6))),
        ("Teal", Some(Accent::preset(0x0f8a80))),
    ],
    [
        ("Green", Some(Accent::preset(0x2f855a))),
        ("Orange", Some(Accent::preset(0xe8791e))),
        ("Pink", Some(Accent::preset(0xc2397a))),
    ],
];

#[derive(Clone)]
pub(in crate::ui) struct Settings {
    pub look: Signal<Look>,
    pub(super) preferences: Signal<Preferences>,
    /// The installed families, once a font list has been opened.
    families: Signal<Option<Rc<[Family]>>>,
    /// The scheme "System" stands for.
    system: Signal<ColorScheme>,
    /// Set once the event loop runs and the desktop's setting may be watched.
    watch_desktop: Signal<bool>,
    message: Signal<String>,
    /// The last applied theme template, kept while the panel is closed.
    pub(super) undo: Signal<Option<templates::Undo>>,
    store: Rc<Store>,
    /// False when the file could not be read, so that it is not overwritten.
    writable: bool,
}

/// The command palette and Appearance panel share a single preferences store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Setting {
    Theme(Appearance),
    HideEmails,
    ReduceMotion,
}

impl Setting {
    pub(in crate::ui) fn checked(self, settings: &Settings, rt: &mut Runtime) -> bool {
        settings.preferences.with(rt, |p| match self {
            Self::Theme(mode) => p.appearance == mode,
            Self::HideEmails => p.hide_emails,
            Self::ReduceMotion => p.reduce_motion,
        })
    }

    pub(in crate::ui) fn apply(self, settings: &Settings, rt: &mut Runtime) {
        settings.change(rt, |p| self.edit(p));
    }

    fn edit(self, p: &mut Preferences) {
        match self {
            Self::Theme(mode) => p.appearance = mode,
            Self::HideEmails => p.hide_emails = !p.hide_emails,
            Self::ReduceMotion => p.reduce_motion = !p.reduce_motion,
        }
    }
}

/// Loads the preferences and keeps the window's color scheme and the returned
/// look in step with them.
pub(in crate::ui) fn install(cx: &mut Cx, store: Store, appearance: Appearance) -> Settings {
    let (initial, message, writable) = match store.load_or_default(appearance) {
        Ok(preferences) => (preferences, String::new(), true),
        Err(error) => (
            Preferences::default(),
            format!("Changes will not be saved: {error:#}"),
            false,
        ),
    };
    let window = cx.color_scheme();
    let opening = window.with_untracked(cx, |scheme| *scheme);
    let system = cx.signal(opening);
    let look = cx.signal(Look {
        hide_emails: initial.hide_emails,
        scheme: opening,
        accent: initial.accent.map(|a| (a, a.takes_dark_text())),
        weight: initial.text_weight,
    });
    // Provided here, so that every view below the root follows it.
    let typography = cx.provide(Typography::from(&initial));
    let preferences = cx.signal(initial);

    // The window's scheme is both what the platform reports and what widgets
    // draw with. Remember our own writes to tell the two apart.
    let written = Rc::new(Cell::new(opening));
    cx.effect({
        let written = written.clone();
        move |runtime| {
            let reported = window.get(runtime);
            if reported != written.get() {
                crate::ui::set(runtime, system, reported);
            }
        }
    });
    cx.effect(move |runtime| {
        let chosen = preferences.get(runtime);
        let scheme = match chosen.appearance {
            Appearance::System => system.get(runtime),
            Appearance::Light => ColorScheme::Light,
            Appearance::Dark => ColorScheme::Dark,
        };
        written.set(scheme);
        crate::ui::set(runtime, typography, Typography::from(&chosen));
        crate::ui::set(runtime, window, scheme);
        crate::ui::set(
            runtime,
            look,
            Look {
                hide_emails: chosen.hide_emails,
                scheme,
                accent: chosen.accent.map(|a| (a, a.takes_dark_text())),
                weight: chosen.text_weight,
            },
        );
    });

    let watch_desktop = cx.signal(false);
    if store.follows_desktop {
        // Watching may start threads, which must wait for the event loop.
        cx.spawn(
            async { tokio::time::sleep(Duration::ZERO).await },
            move |cx, ()| watch_desktop.set(cx, true),
        );
    }

    Settings {
        look,
        preferences,
        families: cx.signal(None),
        system,
        watch_desktop,
        message: cx.signal(message),
        undo: cx.signal(None),
        store: Rc::new(store),
        writable,
    }
}

/// The text weight that everything below inherits, unless it sets its own.
pub(in crate::ui) fn text_weight(look: Signal<Look>) -> Modifier {
    Modifier::Bound(Box::new(move |runtime| {
        // CrownUI does not re-export the weight type by name.
        let mut weight = TextStyle::default().font_weight;
        weight.0 = look.with(runtime, |look| look.weight.value());
        StyleProp::FontWeight(weight)
    }))
}

impl Settings {
    pub(super) fn families(&self, cx: &mut Cx) -> Signal<Option<Rc<[Family]>>> {
        let families = self.families;
        if families.with_untracked(cx, Option::is_none) {
            let directories = self.store.font_directories.clone();
            if self.store.follows_desktop {
                cx.spawn(
                    async move {
                        tokio::task::spawn_blocking(move || fonts::scan(&directories))
                            .await
                            .unwrap_or_default()
                    },
                    move |cx, found| families.set(cx, Some(found.into())),
                );
            } else {
                families.set(cx, Some(fonts::scan(&directories).into()));
            }
        }
        families
    }

    /// Reads the preferences without subscribing to them.
    pub(super) fn current<T>(&self, cx: &mut Cx, read: fn(&Preferences) -> T) -> T {
        self.preferences.with_untracked(cx, read)
    }

    /// Reads the preferences and follows their changes.
    pub(super) fn watched<T>(&self, rt: &mut Runtime, read: fn(&Preferences) -> T) -> T {
        self.preferences.with(rt, read)
    }

    pub(super) fn change(&self, cx: &mut Runtime, edit: impl FnOnce(&mut Preferences)) {
        let current = self.preferences.with_untracked(cx, Clone::clone);
        let mut next = current.clone();
        edit(&mut next);
        if next == current {
            return;
        }
        self.preferences.set(cx, next.clone());
        if self.writable {
            let message = match self.store.save(&next) {
                Ok(()) => String::new(),
                Err(error) => format!("Not saved: {error:#}"),
            };
            crate::ui::set(cx, self.message, message);
        }
    }

    /// One of a set of exclusive options, in the accent color while chosen.
    fn choice<C, F>(&self, label: &'static str, chosen: C, choose: F) -> impl View + use<C, F>
    where
        C: Fn(&Preferences) -> bool + Copy + 'static,
        F: Fn(&mut Preferences) + 'static,
    {
        let (look, preferences) = (self.look, self.preferences);
        let settings = self.clone();
        let selected = move |runtime: &mut Runtime| preferences.with(runtime, chosen);
        button(label)
            .label(bind(move |rt| {
                if selected(rt) {
                    format!("{label}, selected")
                } else {
                    label.to_owned()
                }
            }))
            .flex_1()
            .bg(bind(move |runtime| {
                let palette = palette(look.get(runtime));
                if selected(runtime) {
                    palette.accent
                } else {
                    palette.raised
                }
            }))
            .text_color(bind(move |runtime| {
                let palette = palette(look.get(runtime));
                if selected(runtime) {
                    palette.on_accent
                } else {
                    palette.text
                }
            }))
            .on_click(move |cx, _| settings.change(cx, &choose))
    }
}

pub(super) fn heading(look: Signal<Look>, title: &'static str) -> impl View + use<> {
    text(title)
        .text_size(sized(11.0))
        .text_color(tone(look, |p| p.muted))
}

pub(super) fn row(views: impl ViewSeq) -> impl View {
    hstack(views).gap(4.0)
}

fn code_size_menu(settings: &Settings) -> impl View + use<> {
    use crate::ui::markdown::mounted;
    use crownui::kit::{context_menu_at, menu_item};
    let settings = settings.clone();
    component(move |cx| {
        let place = cx.signal(None);
        let anchor = cx.signal(None::<Signal<Rect>>);
        let preferences = settings.preferences;
        let choose = settings.clone();
        let menu = context_menu_at(place, move || {
            (10..=16)
                .map(|size| {
                    let choose = choose.clone();
                    menu_item(format!("{size} pt")).on_click(move |cx, _| {
                        choose.change(cx, |p| p.code_size = Some(size));
                    })
                })
                .collect::<Vec<_>>()
        });
        let toggle = button(bind(move |rt| {
            let size = preferences.with(rt, |p| p.code_size.unwrap_or(13).clamp(10, 16));
            format!("Code & diff font size · {size} pt")
        }))
        .bg(tone(settings.look, |p| p.raised))
        .on_click(move |cx, _| {
            if let Some(rect) = anchor.get(cx) {
                let rect = rect.get(cx);
                place.set(cx, Some(Point::new(rect.min_x(), rect.max_y())));
            }
        });
        vstack((
            mounted(toggle, move |cx, node| {
                let rect = cx.observe_rect(node);
                anchor.set(cx, Some(rect));
            }),
            menu,
        ))
        .items_stretch()
    })
}

fn width_slider(settings: &Settings) -> impl View + use<> {
    use crownui::kit::{SliderOptions, slider};
    let settings = settings.clone();
    component(move |cx| {
        let initial =
            settings.current(cx, |p| p.conversation_width.unwrap_or(660).clamp(560, 1200));
        let width = cx.signal(f32::from(initial));
        let dragging = cx.signal(false);
        let settings = settings.clone();
        // A drag updates the label immediately. Commit once on release to avoid
        // syncing the preferences file on every pointer motion.
        let mut last = initial;
        cx.effect(move |rt| {
            if dragging.get(rt) {
                return;
            }
            let next = width.get(rt).round() as u16;
            if next != last {
                last = next;
                settings.change(rt, |p| p.conversation_width = Some(next));
            }
        });
        vstack((
            text(bind(move |rt| {
                format!("Conversation width · {:.0}", width.get(rt))
            }))
            .text_size(sized(12.0)),
            slider(width)
                .range(560., 1200.)
                .step(10.)
                .label("Conversation width")
                .w_full()
                .on_drag_start(move |cx, _| dragging.set(cx, true))
                .on_drag_end(move |cx, _| dragging.set(cx, false)),
        ))
        .items_stretch()
        .gap(3.)
    })
}

fn options(settings: &Settings, search: search::Search) -> impl View + use<> {
    let look = settings.look;
    let appearance = |label: &'static str, value: Appearance| {
        settings.choice(
            label,
            move |p| p.appearance == value,
            move |p| p.appearance = value,
        )
    };
    let accent = |(label, value): (&'static str, Option<Accent>)| {
        settings.choice(label, move |p| p.accent == value, move |p| p.accent = value)
    };
    let weight = |label: &'static str, value: TextWeight| {
        settings.choice(
            label,
            move |p| p.text_weight == value,
            move |p| p.text_weight = value,
        )
    };
    let size = |label: &'static str, value: TextSize| {
        settings.choice(
            label,
            move |p| p.text_size == value,
            move |p| p.text_size = value,
        )
    };
    let message = settings.message;
    let theme_modes = row((
        appearance("System", Appearance::System),
        appearance("Light", Appearance::Light),
        appearance("Dark", Appearance::Dark),
    ));
    let weights = row((
        weight("Thin", TextWeight::Thin),
        weight("Regular", TextWeight::Regular),
        weight("Heavier", TextWeight::Heavier),
    ));
    let sizes = row((
        size("90%", TextSize::Small),
        size("100%", TextSize::Regular),
        size("115%", TextSize::Large),
        size("130%", TextSize::Larger),
    ));
    let typography = vstack((
        heading(look, "Text size"),
        search.target("Text size", "interface scale 90% 100% 115% 130%", sizes),
        heading(look, "Fonts"),
        search.target(
            "Interface font",
            "family",
            pickers::font(settings, Slot::Interface),
        ),
        search.target(
            "Code font",
            "editor family monospace",
            pickers::font(settings, Slot::Code),
        ),
        search.target("Code & diff font size", "editor", code_size_menu(settings)),
        search.target(
            "Conversation width",
            "chat transcript",
            width_slider(settings),
        ),
        heading(look, "Accessibility"),
        search.target(
            "Reduce motion",
            "accessibility animation",
            settings.choice(
                "Reduce motion",
                |p| p.reduce_motion,
                |p| p.reduce_motion = !p.reduce_motion,
            ),
        ),
    ))
    .items_stretch()
    .gap(4.);
    vstack((
        search::field(search.clone(), look),
        heading(look, "Theme"),
        search.target("Theme", "light dark system mode", theme_modes),
        heading(look, "Accent"),
        row(ACCENTS[0].map(accent).into_iter().collect::<Vec<_>>()),
        row(ACCENTS[1].map(accent).into_iter().collect::<Vec<_>>()),
        search.target(
            "Accent color",
            "custom blue teal green orange pink",
            custom_accent(settings),
        ),
        heading(look, "Text weight"),
        search.target("Text weight", "thin regular heavier bold", weights),
        typography,
        search.target(
            "Hide reply emails",
            "privacy",
            settings.choice(
                "Hide reply emails",
                |p| p.hide_emails,
                |p| p.hide_emails = !p.hide_emails,
            ),
        ),
        search.target(
            "Theme templates",
            "import export preview path",
            templates::section(settings),
        ),
        text(bind(move |rt| message.get(rt)))
            .text_size(sized(11.0))
            .text_color(tone(look, |p| p.on_warning)),
    ))
    .items_stretch()
    .gap(4.0)
}

fn custom_accent(settings: &Settings) -> impl View + use<> {
    let preferences = settings.preferences;
    let look = settings.look;
    let settings = settings.clone();
    component(move |cx| {
        let saved = preferences.with_untracked(cx, |p| p.accent);
        let hex = cx.signal(saved.map(String::from).unwrap_or_default());
        let apply = move |cx: &mut Cx| {
            if let Some(accent) = hex.with_untracked(cx, |text| Accent::parse(text)) {
                settings.change(cx, |p| p.accent = Some(accent));
            }
        };
        let submit = apply.clone();
        row((
            text_field(hex, "#rrggbb")
                .label("Custom accent color")
                .flex_1()
                .min_w(0.0)
                .on_submit(move |cx, _| submit(cx)),
            accented(button("Apply accent"), look)
                .disabled(bind(move |rt| {
                    hex.with(rt, |text| Accent::parse(text).is_none())
                }))
                .on_click(move |cx, _| apply(cx)),
        ))
    })
}

/// A collapsible panel of the appearance settings.
pub(in crate::ui) fn panel(settings: Settings, search: search::Search) -> impl View {
    let look = settings.look;
    let system = settings.system;
    let watch_desktop = settings.watch_desktop;
    component(move |cx| {
        let open = cx.signal(false);
        let desktop = keyed(
            move |rt| watch_desktop.get(rt),
            move |cx, watch| {
                if watch {
                    let theme = provide_configured_theme(cx);
                    cx.effect(move |runtime| {
                        let scheme = if theme.with(runtime, |theme| theme.mode.is_dark()) {
                            ColorScheme::Dark
                        } else {
                            ColorScheme::Light
                        };
                        crate::ui::set(runtime, system, scheme);
                    });
                }
                vstack(()).display_none().boxed()
            },
        )
        .display_none();
        let search = search.clone();
        let body = keyed(
            move |rt| open.get(rt),
            move |_, shown| {
                if shown {
                    scroll_view(options(&settings, search.clone()))
                        .max_h(268.0)
                        .boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            },
        );
        vstack((
            desktop,
            body,
            button("Appearance")
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    let shown = open.with_untracked(cx, |shown| *shown);
                    open.set(cx, !shown);
                }),
        ))
        .items_stretch()
        .gap(4.0)
        .shrink(0.0)
    })
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn theme_choices_are_idempotent_and_switches_reversible() {
        let mut prefs = Preferences::default();
        let original = prefs.clone();
        Setting::Theme(Appearance::Dark).edit(&mut prefs);
        Setting::Theme(Appearance::Dark).edit(&mut prefs);
        assert_eq!(prefs.appearance, Appearance::Dark);
        for action in [Setting::HideEmails, Setting::ReduceMotion] {
            action.edit(&mut prefs);
            action.edit(&mut prefs);
        }
        Setting::Theme(original.appearance).edit(&mut prefs);
        assert_eq!(prefs, original);
    }
}
