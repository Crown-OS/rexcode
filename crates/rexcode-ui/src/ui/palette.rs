//! The command palette: Ctrl+K searches the screens and chats and goes to one.
//! Focus stays in the search field, where the arrow keys move the selection,
//! Enter opens it and Escape closes the palette.

pub(super) mod sheet;

use std::path::PathBuf;
use std::rc::Rc;

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::kit::{dialog, icon_colored, icons};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::Appearance;
use super::chats::file_mentions;
use super::project_rail::tile_colors;
use super::provider_mark;
use super::sidebar_activity::agent_of;
use super::sidebar_layout::SidebarLayout;
use super::theme::controls::Setting;
use super::theme::typography::{self, Motion, sized};
use super::theme::{self, tone};
use super::{App, set};
use crate::model::Screen;
use crate::new_chat::Agent;
use crate::present::ChatItem;

/// Opens the palette, and closes it again while it is open. The two buttons
/// that carry it never both take keys, because the dialog is modal.
pub(super) const TOGGLE: Keybind = Keybind {
    key: Key::Character('k'),
    modifiers: Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    },
};
// zgx ds/command_palette.luau. CrownUI's sheet caps the outer width
// at 560 including its 20px padding and 1px border on both sides.
const PANEL_WIDTH: f32 = 518.0;
const ROW: f32 = 36.0;
const SESSION: f32 = 52.0;
const GAP: f32 = 2.0;
const MAX_HEIGHT: f32 = 440.0;
const NOTE_HEIGHT: f32 = 196.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    All,
    Sessions,
    Commands,
    Files,
    Settings,
}

impl Scope {
    fn next(self, reverse: bool) -> Self {
        use Scope::*;
        match (self, reverse) {
            (All, false) | (Commands, true) => Sessions,
            (Sessions, false) | (Files, true) => Commands,
            (Commands, false) | (Settings, true) => Files,
            (Files, false) | (All, true) => Settings,
            (Settings, false) | (Sessions, true) => All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Sessions => "Sessions",
            Self::Commands => "Commands",
            Self::Files => "Files",
            Self::Settings => "Settings",
        }
    }

    fn height(self) -> f32 {
        if self == Self::Sessions { SESSION } else { ROW }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Counts {
    sessions: usize,
    commands: usize,
    files: usize,
    settings: usize,
}

impl Counts {
    fn in_scope(self, scope: Scope) -> usize {
        match scope {
            Scope::All => self.commands + self.sessions + self.files + self.settings,
            Scope::Sessions => self.sessions,
            Scope::Commands => self.commands,
            Scope::Files => self.files,
            Scope::Settings => self.settings,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Project {
    root: PathBuf,
    hide_dotfiles: bool,
}

impl Project {
    fn open(&self, controller: &mut crate::Controller, path: &str) {
        let files = controller.files();
        if files.root() != self.root || files.hide_dotfiles() != self.hide_dotfiles {
            return;
        }
        controller.show(Screen::Files);
        controller.files_mut().select(path);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    NewChat,
    ToggleSidebar(Store<SidebarLayout>),
    Screen(Screen),
    Chat(ConversationId),
    Setting(Setting),
    File(Rc<Project>, Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
struct Destination {
    target: Target,
    label: String,
    /// The agent a chat is bound to, shown beside it. Queries ignore it.
    agent: Option<String>,
    project: Option<Rc<super::projects::Project>>,
    /// The lowercase text that queries match.
    folded: String,
}

impl Destination {
    fn new(target: Target, verb: &str, name: &str) -> Self {
        let label = format!("{verb} {name}");
        let folded = match target {
            Target::NewChat | Target::ToggleSidebar(_) => label.to_lowercase(),
            _ => name.to_lowercase(),
        };
        Self {
            target,
            label,
            agent: None,
            project: None,
            folded,
        }
    }
}

/// Keep the index alive while moving between scopes. A query of two
/// characters starts the first scan, as does opening Files explicitly.
fn project_index(
    cx: &mut Cx,
    app: App,
    query: Signal<String>,
    scope: Signal<Scope>,
    project: Signal<Option<Rc<Project>>>,
    files: Signal<Option<Rc<file_mentions::Files>>>,
) -> impl View + use<> {
    let wanted = cx.signal(false);
    cx.effect(move |rt| {
        if !wanted.get(rt)
            && (scope.get(rt) == Scope::Files
                || query.with(rt, |q| q.trim().chars().nth(1).is_some()))
        {
            wanted.set(rt, true);
        }
    });
    let source = app.clone();
    keyed(
        move |rt| {
            if !wanted.get(rt) {
                return None;
            }
            source.ui.chrome.with(rt, |_| ());
            let controller = source.controller.try_borrow().ok()?;
            let current = controller.as_ref()?.files();
            Some(Project {
                root: current.root().to_owned(),
                hide_dotfiles: current.hide_dotfiles(),
            })
        },
        move |cx, next: Option<Project>| {
            files.set(cx, None);
            project.set(cx, next.map(Rc::new));
            if project.with_untracked(cx, Option::is_some) {
                file_mentions::index_project(cx, &app, files);
            }
            vstack(()).display_none()
        },
    )
    .display_none()
}

/// Count every match, but only allocate paths for visible result groups.
/// Capturing the project and exact path keeps delayed clicks independent
/// of the display order and of future directory scans.
fn file_hits(
    project: &Rc<Project>,
    files: &file_mentions::Files,
    needle: &str,
    scope: Scope,
) -> (usize, Vec<Rc<Destination>>) {
    if scope != Scope::Files && needle.chars().nth(1).is_none() {
        return (0, Vec::new());
    }
    let limit = match scope {
        Scope::All => 5,
        Scope::Files => 150,
        _ => 0,
    };
    let (total, paths) = files.ranked(needle, limit);
    let shown = paths
        .into_iter()
        .map(|path| {
            Rc::new(Destination {
                target: Target::File(Rc::clone(project), Rc::from(path)),
                label: format!("Open file {path}"),
                agent: None,
                project: None,
                folded: String::new(),
            })
        })
        .collect();
    (total, shown)
}

/// The button that opens the palette, and the palette itself.
pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let open = cx.signal(false);
        let scheme = app.ui.scheme;
        let jumps = app.ui.jumps;
        let motion = Motion::of(cx);
        hstack((
            button("Search  Ctrl+K")
                .label("Search")
                .bg(tone(scheme, |p| p.raised))
                .shortcut(TOGGLE)
                .on_click(move |cx, _| {
                    // The dialog takes the release of Ctrl.
                    jumps.release(cx);
                    motion.apply(cx, |cx| open.set(cx, true));
                }),
            dialog(open, move || body(app.clone(), open, None)),
        ))
    })
}

/// Built each time the palette opens, so nothing is searched while it is closed
/// and every opening starts with an empty query.
fn body(app: App, open: Signal<bool>, window: Option<(Signal<Size>, SidebarLayout)>) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let still = Motion::of(cx).reduced(cx);
        // Keep one layout handle per modal rather than copying its signals
        // into every result. The classic palette has no workspace actions.
        let layout = window.map(|(_, layout)| cx.store(layout));
        let room = cx.memo(move |rt| match window {
            Some((size, _)) => sheet::Room::for_window(size.get(rt)),
            None => sheet::Room {
                width: PANEL_WIDTH,
                top: 0.,
                list: MAX_HEIGHT,
                footer: 40.,
                scopes: 38.,
            },
        });
        let query = cx.signal(String::new());
        let all = cx.signal(Vec::new());
        let results = cx.signal(Vec::<Rc<Destination>>::new());
        let scope = cx.signal(Scope::All);
        let counts = cx.signal(Counts::default());
        let count = cx.signal(0_usize);
        let revision = cx.signal(0_u64);
        let active = cx.signal(0_usize);
        let handle = ScrollHandle::new(cx);

        let project = cx.signal(None);
        let files = cx.signal(None);
        let loader = project_index(cx, app.clone(), query, scope, project, files);
        let needle = cx.memo(move |rt| query.with(rt, |query| query.trim().to_lowercase()));
        let hits = cx.memo(move |rt| {
            let Some(project) = project.get(rt) else {
                return (0, Vec::new());
            };
            let Some(index) = files.get(rt) else {
                return (0, Vec::new());
            };
            let selected = scope.get(rt);
            needle.with(rt, |q| file_hits(&project, &index, q, selected))
        });

        let source = app.clone();
        cx.effect(move |runtime| {
            let mut found = ui.chats.with(runtime, |chats| destinations(chats, layout));
            let (projects, members) = ui.folds.tree(runtime);
            let names: std::collections::BTreeMap<_, _> = projects
                .into_iter()
                .map(|project| (project.id, Rc::new(project)))
                .collect();
            for destination in &mut found {
                if let Target::Chat(id) = destination.target {
                    destination.agent = agent_of(&source, id);
                    destination.project = members.get(&id).and_then(|key| names.get(key)).cloned();
                }
            }
            set(
                runtime,
                all,
                found.into_iter().map(Rc::new).collect::<Vec<_>>(),
            );
        });
        let mut previous = (String::new(), Scope::All);
        cx.effect(move |runtime| {
            let needle = needle.get(runtime);
            let selected = scope.get(runtime);
            let (mut found, mut totals) = all.with(runtime, |all| search(all, &needle, selected));
            hits.with(runtime, |(count, paths)| {
                totals.files = *count;
                found.extend(paths.iter().cloned());
            });
            set(runtime, counts, totals);
            let typed = needle != previous.0 || selected != previous.1;
            previous = (needle, selected);
            if !typed && results.with_untracked(runtime, |shown| *shown == found) {
                return;
            }
            // A new query selects the best match. A changed chat list keeps
            // the selection on the same destination.
            let kept = (!typed)
                .then(|| {
                    let index = active.with_untracked(runtime, |index| *index);
                    let target = results.with_untracked(runtime, |shown| {
                        shown.get(index).map(|d| d.target.clone())
                    })?;
                    found.iter().position(|d| d.target == target)
                })
                .flatten();
            set(runtime, active, kept.unwrap_or(0));
            set(runtime, count, found.len());
            set(runtime, results, found);
            revision.update(runtime, |revision| *revision += 1);
            if kept.is_none() {
                handle.scroll_to_offset(runtime, Vector::ZERO);
            }
        });

        let submit = app.clone();
        let rows = app.clone();
        // Keep one virtual row per destination so keyboard indices stay stable.
        let heading = move |rt: &mut Runtime| {
            if ui.workspace && room.get(rt).list >= 144. && count.get(rt) != 0 {
                32.
            } else {
                0.
            }
        };
        let list = keyed(
            move |rt| scope.get(rt),
            move |_, selected: Scope| {
                let rows = rows.clone();
                let height = selected.height() + GAP;
                lazy_list(count, revision, height, move |cx, index| {
                    let found = results.with_untracked(cx, |results| results.get(index).cloned());
                    vstack(
                        found.map(|found| row(rows.clone(), open, active, index, &found, selected)),
                    )
                    .items_stretch()
                    .px(4.0)
                })
                .scroll_handle(handle)
                .h(bind(move |rt| {
                    (height * count.get(rt) as f32).min(room.get(rt).list - heading(rt) * 1.25)
                }))
            },
        )
        .flex_col()
        .items_stretch();

        let rule = move || {
            hstack(()).h(1.0).shrink(0.0).bg(bind(move |rt| {
                let look = ui.scheme.get(rt);
                if ui.workspace && look.scheme == ColorScheme::Dark {
                    rgb(0x151517)
                } else {
                    theme::palette(look).border
                }
            }))
        };
        let tab = move |kind: Scope| {
            hstack((
                text(kind.label())
                    .text_color(bind(move |rt| {
                        let palette = theme::palette(ui.scheme.get(rt));
                        if scope.get(rt) == kind {
                            palette.text
                        } else {
                            palette.muted
                        }
                    }))
                    .font_medium()
                    .text_size(sized(12.0))
                    .truncate()
                    .min_w(0.0),
                text(bind(move |rt| {
                    // An unrequested scan has no count yet. Keep the tab
                    // available without implying that the project is empty.
                    if room.get(rt).width < 400.0 {
                        return String::new();
                    }
                    if kind == Scope::Files
                        && (files.with(rt, Option::is_none)
                            || (scope.get(rt) != Scope::Files
                                && needle.with(rt, |q| q.chars().nth(1).is_none())))
                    {
                        String::new()
                    } else {
                        counts.get(rt).in_scope(kind).to_string()
                    }
                }))
                .text_size(sized(11.0))
                .text_color(tone(ui.scheme, |p| p.tertiary)),
            ))
            .items_center()
            .h(26.0)
            .min_w(0.0)
            .px(bind(
                move |rt| if room.get(rt).width < 400. { 4. } else { 8. },
            ))
            .gap(bind(
                move |rt| if room.get(rt).width < 400. { 0. } else { 6. },
            ))
            .rounded(8.0)
            .role(Role::Button)
            .label(kind.label())
            .focusable(false)
            .value(bind(move |rt| {
                if scope.get(rt) == kind {
                    "Selected".to_owned()
                } else {
                    String::new()
                }
            }))
            .bg(bind(move |rt| {
                if scope.get(rt) == kind {
                    theme::palette(ui.scheme.get(rt)).own
                } else {
                    TRANSPARENT
                }
            }))
            .cursor(CursorIcon::Pointer)
            .on_pointer_down(|_, event| event.prevent_default())
            .on_click(move |cx, _| set(cx, scope, kind))
        };

        let panel = vstack((
            loader,
            hstack((
                icon_colored(icons::SEARCH, 1.7, |t| t.text.icon_muted).size(16.0),
                super::markdown::mounted(
                    text_field(query, "Search sessions, commands and files…")
                        .label("Search chats and screens")
                        .h(28.0)
                        .p(0.0)
                        .overflow_hidden()
                        .w_full()
                        .min_w(0.0)
                        .bg(TRANSPARENT)
                        .text_size(sized(14.0))
                        .on_submit(move |cx, _| {
                            let index = active.with_untracked(cx, |index| *index);
                            let target = results.with_untracked(cx, |results| {
                                results.get(index).map(|d| d.target.clone())
                            });
                            if let Some(target) = target {
                                go(cx, &submit, open, target);
                            }
                        }),
                    move |cx, field| {
                        if ui.workspace {
                            cx.request_focus_without_scrolling(field);
                        }
                    },
                )
                .flex_1()
                .min_w(0.0)
                .items_stretch(),
            ))
            .h(52.0)
            .shrink(0.0)
            .items_center()
            .px(12.0)
            .gap(10.0),
            rule(),
            hstack((
                tab(Scope::All),
                tab(Scope::Sessions),
                tab(Scope::Commands),
                tab(Scope::Files),
                tab(Scope::Settings),
                spacer(),
                show(
                    bind(move |rt| room.get(rt).width >= 545.0),
                    move || {
                        hstack((
                            keycap(ui.scheme, "Tab"),
                            text("Next scope")
                                .text_color(tone(ui.scheme, |p| p.tertiary))
                                .text_size(sized(11.0)),
                        ))
                        .items_center()
                        .gap(6.0)
                        .pr(8.0)
                    },
                    || vstack(()).display_none(),
                ),
            ))
            .items_center()
            .h(bind(move |rt| room.get(rt).scopes))
            .overflow_hidden()
            .hidden(bind(move |rt| room.get(rt).scopes == 0.))
            .gap(2.0)
            .px(4.0),
            rule(),
            hstack(
                text(bind(move |rt| {
                    let selected = scope.get(rt);
                    if selected == Scope::All {
                        "Results"
                    } else {
                        selected.label()
                    }
                    .to_owned()
                }))
                .font_medium()
                .text_size(sized(11.0))
                .text_color(tone(ui.scheme, |p| p.tertiary)),
            )
            .items_center()
            .px(12.)
            .h(bind(heading))
            .overflow_hidden(),
            list,
            hstack(()).h(bind(move |rt| heading(rt) * 0.25)),
            show(
                bind(move |rt| count.get(rt) == 0),
                move || {
                    vstack((
                        text(bind(move |rt| {
                            if scope.get(rt) == Scope::Files && files.with(rt, Option::is_none) {
                                "LISTING PROJECT FILES…"
                            } else if query.with(rt, |q| q.trim().is_empty()) {
                                "NOTHING HERE YET"
                            } else if counts.get(rt).in_scope(Scope::All) > 0 {
                                "NOTHING IN THIS SCOPE"
                            } else {
                                "NO MATCHES"
                            }
                            .to_owned()
                        }))
                        .text_size(sized(11.0))
                        .text_color(tone(ui.scheme, |p| p.muted)),
                        text(bind(move |rt| {
                            let n = counts.get(rt).in_scope(Scope::All);
                            if scope.get(rt) == Scope::Files && files.with(rt, Option::is_none) {
                                String::new()
                            } else if n > 0 {
                                format!("{n} elsewhere. Select All to search everything.")
                            } else {
                                "Try another chat title, command, file or setting.".to_owned()
                            }
                        }))
                        .text_size(sized(12.0))
                        .text_color(tone(ui.scheme, |p| p.tertiary)),
                    ))
                    .h(bind(move |rt| NOTE_HEIGHT.min(room.get(rt).list)))
                    .overflow_hidden()
                    .gap(8.0)
                    .items_center()
                    .justify_center()
                },
                || vstack(()).display_none(),
            ),
            rule(),
            hstack((
                show(
                    bind(move |rt| count.get(rt) > 0 && room.get(rt).width >= 300.),
                    move || keycap(ui.scheme, "Enter"),
                    || vstack(()).display_none(),
                ),
                text(bind(move |rt| match count.get(rt) {
                    0 => String::new(),
                    count => {
                        let index = active.get(rt);
                        let verb =
                            results.with(rt, |rows| match rows.get(index).map(|d| &d.target) {
                                Some(Target::NewChat | Target::ToggleSidebar(_)) => "Run",
                                Some(Target::Setting(Setting::Theme(_))) => "Apply",
                                Some(Target::Setting(_)) => "Toggle",
                                _ => "Open",
                            });
                        let note = if scope.get(rt) == Scope::Files
                            && files.with(rt, |files| files.as_ref().is_some_and(|f| f.partial()))
                        {
                            "  ·  partial index"
                        } else {
                            ""
                        };
                        format!("{verb}    {} of {count}{note}", index + 1)
                    }
                }))
                .text_size(sized(11.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
                spacer(),
                show(
                    bind(move |rt| room.get(rt).width >= 435. && count.get(rt) > 1),
                    move || {
                        hstack((
                            keycap(ui.scheme, "Up"),
                            keycap(ui.scheme, "Down"),
                            text("Navigate")
                                .text_size(sized(11.0))
                                .text_color(tone(ui.scheme, |p| p.tertiary))
                                .pl(4.0),
                        ))
                        .items_center()
                        .gap(2.0)
                        .pr(10.0)
                    },
                    || vstack(()).display_none(),
                ),
                hstack((
                    keycap(ui.scheme, "esc"),
                    text("Close")
                        .text_size(sized(11.0))
                        .text_color(tone(ui.scheme, |p| p.tertiary)),
                ))
                .gap(6.0)
                .shrink(0.0)
                .role(Role::Button)
                .label("Close search")
                .focusable(true)
                .h(26.0)
                .items_center()
                .cursor(CursorIcon::Pointer)
                .shortcut(TOGGLE)
                .on_click(move |cx, _| open.set(cx, false)),
            ))
            .items_center()
            .h(bind(move |rt| room.get(rt).footer))
            .overflow_hidden()
            .hidden(bind(move |rt| room.get(rt).footer == 0.))
            .px(12.0)
            .gap(6.0),
        ))
        .items_stretch()
        .w(bind(move |rt| room.get(rt).width))
        .mt(bind(move |rt| room.get(rt).top))
        .role(Role::Dialog)
        .label("Command palette")
        .p(if ui.workspace { 1.0 } else { 0.0 })
        .border(if ui.workspace { 1.0 } else { 0.0 })
        .border_color(tone(ui.scheme, |p| p.border))
        .overflow_hidden()
        .on_pointer_down(|_, event| event.stop_propagation())
        .bg(bind(move |rt| {
            let look = ui.scheme.get(rt);
            if ui.workspace && look.scheme == ColorScheme::Dark {
                rgb(0x0b0b0d)
            } else {
                theme::palette(look).surface
            }
        }))
        .text_color(tone(ui.scheme, |p| p.text))
        .rounded(12.0)
        .on_key_down(move |cx, event| {
            let m = event.modifiers;
            if event.key == Key::Named(NamedKey::Tab) && !m.ctrl_key && !m.meta_key && !m.alt_key {
                event.prevent_default();
                scope.update(cx, |s| *s = s.next(m.shift_key));
                return;
            }
            let (forward, distance) = match event.key {
                Key::Named(NamedKey::ArrowDown) if m.is_empty() => (true, 1),
                Key::Named(NamedKey::ArrowUp) if m.is_empty() => (false, 1),
                Key::Named(NamedKey::PageDown) if m.is_empty() => (true, 8),
                Key::Named(NamedKey::PageUp) if m.is_empty() => (false, 8),
                Key::Character('n' | 'j') if m == TOGGLE.modifiers => (true, 1),
                Key::Character('p') if m == TOGGLE.modifiers => (false, 1),
                _ => return,
            };
            event.prevent_default();
            let len = count.with_untracked(cx, |count| *count);
            let mut index = active.with_untracked(cx, |index| *index);
            for _ in 0..distance {
                index = step(index, len, forward);
            }
            set(cx, active, index);
            handle.ensure_visible(cx, index);
        })
        // The dialog's card names its own font and size.
        .modifier(typography::interface_font("Geist"))
        .text_size(sized(14.0));
        // What is inside would otherwise inherit the card's spring.
        if still {
            panel.transition(Curve::linear(0))
        } else {
            panel
        }
    })
}

fn keycap(look: Signal<theme::Look>, label: &'static str) -> impl View {
    hstack(
        text(label)
            .text_size(sized(11.0))
            .text_color(tone(look, |p| p.muted)),
    )
    .h(18.0)
    .px(4.0)
    .rounded(4.0)
    .items_center()
    .bg(tone(look, |p| p.own))
}

/// What a result shows. A chat drops the verb, which its accessible name keeps.
fn shown_label(found: &Destination) -> &str {
    match found.target {
        Target::Chat(_) => found
            .label
            .strip_prefix("Open chat ")
            .unwrap_or(&found.label),
        _ => &found.label,
    }
}

/// The known provider in a binding label such as "Claude · default model".
fn provider_of(binding: &str) -> Option<Agent> {
    let (provider, _) = binding.split_once(" · ")?;
    Agent::ALL
        .into_iter()
        .find(|agent| agent.name() == provider)
}

fn row(
    app: App,
    open: Signal<bool>,
    active: Signal<usize>,
    index: usize,
    found: &Destination,
    scope: Scope,
) -> impl View + use<> {
    let ui = app.ui;
    let target = found.target.clone();
    let glyph = match target {
        Target::NewChat => icons::SQUARE_PEN,
        Target::ToggleSidebar(_) => icons::LIST,
        Target::Screen(Screen::Dashboard) => icons::LAYOUT_DASHBOARD,
        Target::Screen(Screen::Chats) | Target::Chat(_) => icons::MESSAGE_CIRCLE,
        Target::Screen(Screen::Files) => icons::FOLDER,
        Target::Screen(Screen::Terminal) => icons::TERMINAL,
        Target::Screen(Screen::Mcp) => icons::PLUG,
        Target::Setting(_) => icons::SETTINGS,
        Target::File(..) => icons::FILE_TEXT,
    };
    // A button is atomic in CrownUI. Keep the binding as a sibling so
    // assistive technology can still read the chat's provider and model.
    let choose = app.clone();
    let choice = target.clone();
    let name = text(shown_label(found).to_owned())
        .truncate()
        .min_w(0.0)
        .text_size(sized(13.0))
        .role(Role::Button)
        .label(found.label.clone())
        .value(bind(move |rt| {
            if active.get(rt) == index {
                "Selected".to_owned()
            } else {
                String::new()
            }
        }))
        .focusable(false)
        .on_click(move |cx, event| {
            event.stop_propagation();
            go(cx, &choose, open, choice.clone());
        });
    let agent = found.agent.clone().map(|agent| {
        text(agent)
            .truncate()
            .min_w(0.0)
            .text_size(sized(11.0))
            .text_color(tone(ui.scheme, |p| p.tertiary))
    });
    let check = if let Target::Setting(action) = target {
        let settings = Rc::clone(&app.settings);
        Some(
            icon_colored(icons::CHECK, 2.0, |theme| theme.text.icon)
                .size(14.0)
                .shrink(0.0)
                .hidden(bind(move |rt| !action.checked(&settings, rt))),
        )
    } else {
        None
    };
    let content = if scope == Scope::Sessions {
        let project = found.project.as_deref().map(|project| {
            let (fill, ink) = tile_colors(project.hue());
            let tile = hstack(
                text(project.shown_icon())
                    .text_size(sized(11.0))
                    .font_semibold(),
            )
            .items_center()
            .justify_center()
            .size(12.0)
            .shrink(0.0)
            .rounded(4.0)
            .bg(rgb(fill))
            .text_color(rgb(ink));
            let name = text(project.name.clone())
                .truncate()
                .min_w(0.0)
                .text_size(sized(11.0))
                .text_color(tone(ui.scheme, |p| p.tertiary));
            hstack((tile, name)).items_center().gap(4.0).min_w(0.0)
        });
        vstack((name, hstack((project, agent)).items_center().gap(12.0)))
            .items_stretch()
            .gap(2.0)
            .flex_1()
            .min_w(0.0)
            .boxed()
    } else {
        hstack((name.flex_1(), agent))
            .items_center()
            .gap(8.0)
            .flex_1()
            .min_w(0.0)
            .boxed()
    };
    // zgx draws a bare 14px mark in the same 18px slot as other glyphs.
    let glyph = match found.agent.as_deref().and_then(provider_of) {
        Some(agent) => provider_mark::mark(agent, 14.0, 1.0).boxed(),
        None => icon_colored(glyph, 1.7, |t| t.text.icon_muted)
            .size(16.0)
            .shrink(0.0)
            .boxed(),
    };
    let slot = hstack(glyph)
        .w(18.0)
        .h(18.0)
        .shrink(0.0)
        .items_center()
        .justify_center();
    // A two-line session keeps its mark beside the title.
    let two_lines = scope == Scope::Sessions && matches!(target, Target::Chat(_));
    let age = match target {
        Target::Chat(id) if two_lines => Some(
            text(bind(move |rt| {
                ui.ages.with(rt, |ages| {
                    ages.get(&id).map(ToString::to_string).unwrap_or_default()
                })
            }))
            .text_size(sized(11.0))
            .text_color(tone(ui.scheme, |p| p.tertiary))
            .shrink(0.0),
        ),
        _ => None,
    };
    let shortcut = match target {
        Target::NewChat => Some("N"),
        Target::ToggleSidebar(_) => Some("B"),
        _ => None,
    }
    .map(|letter| {
        hstack((keycap(ui.scheme, "Ctrl"), keycap(ui.scheme, letter)))
            .gap(2.0)
            .shrink(0.0)
    });
    let line = hstack((slot, content, age, check, shortcut));
    let line = if two_lines {
        line.items_start().py(8.0)
    } else {
        line.items_center()
    };
    line.focusable(false)
        .h(scope.height())
        .px(8.0)
        .gap(8.0)
        .rounded(8.0)
        .cursor(CursorIcon::Pointer)
        .bg(bind(move |rt| {
            if active.get(rt) == index {
                theme::palette(ui.scheme.get(rt)).own
            } else {
                TRANSPARENT
            }
        }))
        .on_pointer_move(move |cx, _| set(cx, active, index))
        .on_click(move |cx, _| go(cx, &app, open, target.clone()))
}

fn go(cx: &mut Cx, app: &App, open: Signal<bool>, target: Target) {
    match target {
        Target::NewChat => super::workspace::blank(cx, app),
        Target::ToggleSidebar(layout) => layout.with(cx, |layout| *layout).toggle_visible(cx),
        Target::Screen(screen) => app.act(cx, |c| c.show(screen)),
        Target::Chat(id) => app.act(cx, |c| c.open(id)),
        Target::Setting(action) => action.apply(&app.settings, cx),
        Target::File(project, path) => app.act(cx, |c| project.open(c, &path)),
    }
    open.set(cx, false);
}

/// Workspace actions, screens, chats in sidebar order and settings.
fn destinations(chats: &[ChatItem], layout: Option<Store<SidebarLayout>>) -> Vec<Destination> {
    let screens = [
        (Screen::Dashboard, "Dashboard"),
        (Screen::Chats, "Chats"),
        (Screen::Files, "Files"),
        (Screen::Terminal, "Terminal"),
        (Screen::Mcp, "MCP"),
    ];
    let settings = [
        (Setting::Theme(Appearance::System), "System theme"),
        (Setting::Theme(Appearance::Light), "Light theme"),
        (Setting::Theme(Appearance::Dark), "Dark theme"),
        (Setting::ReduceMotion, "Reduce motion"),
        (Setting::HideEmails, "Hide reply emails"),
    ];
    layout
        .into_iter()
        .flat_map(|layout| {
            [
                Destination::new(Target::NewChat, "New", "chat"),
                Destination::new(Target::ToggleSidebar(layout), "Toggle", "sidebar"),
            ]
        })
        .chain(
            screens
                .into_iter()
                .map(|(screen, name)| Destination::new(Target::Screen(screen), "Go to", name)),
        )
        .chain(
            chats
                .iter()
                .rev()
                .map(|chat| Destination::new(Target::Chat(chat.id), "Open chat", &chat.title)),
        )
        .chain(settings.into_iter().map(|(action, title)| {
            Destination::new(
                Target::Setting(action),
                if matches!(action, Setting::Theme(_)) {
                    "Apply"
                } else {
                    "Toggle"
                },
                title,
            )
        }))
        .collect()
}

/// Bucket the four ranks in one pass. Share the indexed labels and models
/// across keystrokes, and count matches outside the active scope for its tabs.
fn search(all: &[Rc<Destination>], needle: &str, scope: Scope) -> (Vec<Rc<Destination>>, Counts) {
    let mut counts = Counts::default();
    let mut buckets: [Vec<Rc<Destination>>; 4] = Default::default();
    for d in all {
        let Some(rank) = rank(&d.folded, needle) else {
            continue;
        };
        let kind = match d.target {
            Target::Setting(_) => {
                counts.settings += 1;
                Scope::Settings
            }
            // The project index ranks these separately by filename and path.
            Target::File(..) => continue,
            Target::Screen(_) | Target::NewChat | Target::ToggleSidebar(_) => {
                counts.commands += 1;
                Scope::Commands
            }
            Target::Chat(_) => {
                counts.sessions += 1;
                Scope::Sessions
            }
        };
        if scope == Scope::All || scope == kind {
            buckets[rank as usize].push(Rc::clone(d));
        }
    }
    let [mut found, words, substrings, scattered] = buckets;
    found.reserve(words.len() + substrings.len() + scattered.len());
    found.extend(words);
    found.extend(substrings);
    found.extend(scattered);
    (found, counts)
}

/// Lower is better: a prefix, the start of a word, any substring, and last the
/// letters in order with gaps, which covers acronyms.
fn rank(text: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() || text.starts_with(needle) {
        return Some(0);
    }
    let mut parts = text.match_indices(needle).peekable();
    if parts.peek().is_some() {
        let starts_word = parts.any(|(at, _)| {
            text[..at]
                .chars()
                .next_back()
                .is_some_and(|before| !before.is_alphanumeric())
        });
        return Some(if starts_word { 1 } else { 2 });
    }
    let mut letters = text.chars();
    needle
        .chars()
        .all(|wanted| letters.any(|letter| letter == wanted))
        .then_some(3)
}

/// The next selection, wrapping at both ends.
fn step(index: usize, len: usize, forward: bool) -> usize {
    match len {
        0 => 0,
        _ if forward => (index + 1) % len,
        _ => index.checked_sub(1).unwrap_or(len - 1).min(len - 1),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ::semantics::{Role, SemanticId, UiAction};
    use ::view::{LayoutState, TaskExecutor, TaskFuture, TaskId, TextCache};
    use anyhow::{Context, anyhow, bail};
    use crownui::ext::Ui;
    use rexcode_protocol::{Request, Response};

    use super::*;
    use crate::Controller;
    use crate::index::Index;
    use crate::worker::Transport;

    fn matches(names: &[&str], query: &str) -> Vec<String> {
        let all: Vec<_> = names
            .iter()
            .map(|name| {
                Rc::new(Destination::new(
                    Target::Screen(Screen::Chats),
                    "Open",
                    name,
                ))
            })
            .collect();
        search(&all, query, Scope::All)
            .0
            .iter()
            .map(|d| d.folded.clone())
            .collect()
    }

    #[test]
    fn queries_rank_prefixes_words_substrings_then_scattered_letters() {
        let names = ["Scare", "Fix the parser", "A red fox", "Retry uploads"];
        assert_eq!(
            matches(&names, "re"),
            ["retry uploads", "a red fox", "scare", "fix the parser"]
        );
        assert_eq!(matches(&["Refresh models"], "rm"), ["refresh models"]);
        assert_eq!(matches(&["Rebase the branch"], "rbth").len(), 1);
        assert!(matches(&names, "eeeeeeeeeeeeeeeeeeeez").is_empty());
        assert_eq!(matches(&["Ångström"], "ström"), ["ångström"]);
        assert_eq!(matches(&names, "").len(), names.len());
    }

    #[test]
    fn scopes_share_ranked_destinations_and_count_matches_outside_the_filter() {
        let id = ConversationId::new(std::num::NonZeroU128::MIN);
        let source = [
            Rc::new(Destination::new(
                Target::Screen(Screen::Files),
                "Go to",
                "Files",
            )),
            Rc::new(Destination::new(
                Target::Chat(id),
                "Open chat",
                "Find files",
            )),
        ];
        let (found, counts) = search(&source, "fi", Scope::Sessions);
        assert_eq!(counts.in_scope(Scope::All), 2);
        assert_eq!(counts.in_scope(Scope::Sessions), 1);
        assert_eq!(counts.in_scope(Scope::Commands), 1);
        assert_eq!(found.len(), 1);
        assert!(Rc::ptr_eq(&found[0], &source[1]));

        let (found, counts) = search(&source, "find", Scope::Commands);
        assert!(found.is_empty());
        assert_eq!(counts.in_scope(Scope::All), 1);
        assert_eq!(counts.in_scope(Scope::Commands), 0);
        assert_eq!(search(&source, "", Scope::All).0, source);
    }

    #[test]
    fn file_actions_respect_unsaved_edits_and_stale_project_keys() -> anyhow::Result<()> {
        use std::time::{Duration, Instant};
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        std::fs::write(root.join("a.txt"), "one")?;
        std::fs::write(root.join("b.txt"), "two")?;
        let index = Index::new(root.join("list.json"));
        let mut controller = Controller::new(Offline, index, None)?.with_project(root);
        let project = Project {
            root: root.to_owned(),
            hide_dotfiles: false,
        };
        project.open(&mut controller, "a.txt");
        let deadline = Instant::now() + Duration::from_secs(5);
        while controller.files().path() != Some("a.txt") || controller.files().loading() {
            anyhow::ensure!(Instant::now() < deadline, "file was not loaded");
            std::thread::sleep(Duration::from_millis(2));
            controller.tick();
        }
        controller.files_mut().edit("local change".to_owned());
        controller.files_mut().set_hide_dotfiles(true);
        project.open(&mut controller, "b.txt");
        assert_eq!(controller.files().confirm(), None);
        controller.files_mut().set_hide_dotfiles(false);
        project.open(&mut controller, "b.txt");
        assert_eq!(controller.files().confirm(), Some("b.txt"));
        assert_eq!(controller.files().text(), "local change");
        Ok(())
    }

    #[test]
    fn settings_are_separate_from_navigation_commands() {
        let all = destinations(&[], None)
            .into_iter()
            .map(Rc::new)
            .collect::<Vec<_>>();
        let (found, totals) = search(&all, "theme", Scope::Settings);
        assert_eq!(found.len(), 3);
        assert_eq!(totals.in_scope(Scope::Commands), 0);
        assert!(
            found
                .iter()
                .all(|row| matches!(row.target, Target::Setting(Setting::Theme(_))))
        );
        for scope in [
            Scope::All,
            Scope::Sessions,
            Scope::Commands,
            Scope::Files,
            Scope::Settings,
        ] {
            assert_eq!(scope.next(false).next(true), scope);
        }
    }

    #[test]
    fn selection_wraps_and_survives_an_empty_list() {
        assert_eq!(step(2, 3, true), 0);
        assert_eq!(step(0, 3, false), 2);
        assert_eq!(step(0, 0, true), 0);
        assert_eq!(step(0, 0, false), 0);
    }

    struct Offline;

    impl Transport for Offline {
        fn send(&self, _request: &Request) -> anyhow::Result<Response> {
            bail!("daemon offline")
        }
    }

    struct Timers(mpsc::Sender<TaskId>);

    impl TaskExecutor for Timers {
        fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
            let _ = self.0.send(id);
        }

        fn cancel(&mut self, _id: TaskId) {}
    }

    fn find(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [800.0, 801.0] {
            ui.set_viewport(Size::new(size, size));
        }
        locate(ui, role, name)
    }

    fn locate(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
        let tree = ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.role == role && node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    fn press(ui: &mut Ui, role: Role, name: &str, key: &str) -> anyhow::Result<()> {
        let id = find(ui, role, name).with_context(|| format!("no {name}"))?;
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        ui.perform(id, &UiAction::PressKey { keybind })?;
        Ok(())
    }

    const FIELD: &str = "Search chats and screens";

    /// The desktop, connected, with the palette opened by its shortcut.
    fn opened() -> anyhow::Result<(Ui, tempfile::TempDir)> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let root = directory.path().to_owned();
        let mut ui = Ui::new(super::super::root_with_preferences(
            move || Ok(Controller::new(Offline, index, None)?.with_project(root)),
            super::super::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        press(&mut ui, Role::Button, "Search", "Ctrl+K")?;
        Ok((ui, directory))
    }

    #[test]
    fn workspace_sheet_resizes_and_returns_focus_on_escape_and_outside_press() -> anyhow::Result<()>
    {
        use crownui::ext::{PointerButton, PointerEvent, WindowEvent};
        use std::time::Duration;

        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let project = directory.path().to_owned();
        let mut ui = Ui::new(super::super::workspace_with_preferences(
            move || Ok(Controller::new(Offline, index, None)?.with_project(project)),
            super::super::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        let mut layout = LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = TextCache::new(graphics::RecordingTextSystem);
        let mut frame = |ui: &mut Ui, w, h| {
            ui.set_viewport(Size::new(w, h));
            for _ in 0..5 {
                ui.update(Duration::from_millis(16));
                ui.layout(&mut layout, &mut text);
                let _ = ui.take_frame();
                text.finish_frame();
            }
        };

        frame(&mut ui, 960., 640.);
        let opener = locate(&mut ui, Role::TextField, "Message").context("no editor")?;
        ui.perform(opener, &UiAction::Focus)?;
        ui.perform(opener, &UiAction::PressKey { keybind: TOGGLE })?;
        let mut field = None;
        for (w, h) in [(960., 640.), (375., 280.), (320., 180.), (960., 640.)] {
            frame(&mut ui, w, h);
            let search = locate(&mut ui, Role::TextField, FIELD).context("no search")?;
            assert_eq!(*field.get_or_insert(search), search);
            assert_eq!(ui.focused_semantic_id(), Some(search));
            let dialog = locate(&mut ui, Role::Dialog, "Command palette").context("no palette")?;
            let card = ui
                .semantic_tree()
                .get(dialog)
                .context("missing dialog")?
                .bounds;
            assert!(
                card.min_x() >= 0. && card.max_x() <= w && card.min_y() >= 0. && card.max_y() <= h,
                "{w}×{h}: {card:?}"
            );
            if w == 960. {
                assert_eq!(
                    (card.min_x(), card.min_y(), card.size.width),
                    (160., 88., 640.)
                );
            }
        }

        press(&mut ui, Role::TextField, FIELD, "Escape")?;
        frame(&mut ui, 960., 640.);
        assert!(locate(&mut ui, Role::TextField, FIELD).is_none());
        assert_eq!(ui.focused_semantic_id(), Some(opener));
        ui.perform(opener, &UiAction::PressKey { keybind: TOGGLE })?;
        frame(&mut ui, 960., 640.);
        assert!(locate(&mut ui, Role::TextField, FIELD).is_some());
        // Directly above the sidebar Search button. The release must not
        // reopen the modal after the backdrop handles the press.
        let pointer = || PointerEvent {
            button: Some(PointerButton::Primary),
            ..PointerEvent::mouse(Point::new(42., 98.))
        };
        ui.handle_event(&WindowEvent::PointerDown(pointer()));
        frame(&mut ui, 960., 640.);
        ui.handle_event(&WindowEvent::PointerUp(pointer()));
        frame(&mut ui, 960., 640.);
        assert!(locate(&mut ui, Role::TextField, FIELD).is_none());
        assert_eq!(ui.focused_semantic_id(), Some(opener));

        // The palette remains reachable while its own sidebar is hidden.
        for expected in ["Show sidebar", "Hide sidebar"] {
            ui.perform(opener, &UiAction::PressKey { keybind: TOGGLE })?;
            frame(&mut ui, 960., 640.);
            let search = locate(&mut ui, Role::TextField, FIELD).context("no search")?;
            ui.perform(
                search,
                &UiAction::TypeText {
                    text: "toggle side".into(),
                },
            )?;
            frame(&mut ui, 960., 640.);
            assert!(locate(&mut ui, Role::Button, "Toggle sidebar").is_some());
            press(&mut ui, Role::TextField, FIELD, "Enter")?;
            frame(&mut ui, 960., 640.);
            assert!(locate(&mut ui, Role::Button, expected).is_some());
            assert!(locate(&mut ui, Role::TextField, FIELD).is_none());
        }
        Ok(())
    }

    #[test]
    fn typing_narrows_the_results() -> anyhow::Result<()> {
        let (mut ui, _directory) = opened()?;
        assert!(find(&mut ui, Role::Button, "Go to Dashboard").is_some());
        assert!(find(&mut ui, Role::Button, "Toggle sidebar").is_none());
        let id = find(&mut ui, Role::TextField, FIELD).context("no search field")?;
        ui.perform(id, &UiAction::TypeText { text: "fil".into() })?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_some());
        assert!(find(&mut ui, Role::Button, "Go to Dashboard").is_none());

        ui.perform(id, &UiAction::TypeText { text: "zz".into() })?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_none());
        Ok(())
    }

    #[test]
    fn tab_changes_scope_without_discarding_the_query() -> anyhow::Result<()> {
        let (mut ui, _directory) = opened()?;
        let id = find(&mut ui, Role::TextField, FIELD).context("no search field")?;
        ui.perform(id, &UiAction::TypeText { text: "fil".into() })?;
        press(&mut ui, Role::TextField, FIELD, "Tab")?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_none());
        assert!(find(&mut ui, Role::Text, "NOTHING IN THIS SCOPE").is_some());
        press(&mut ui, Role::TextField, FIELD, "Shift+Tab")?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_some());
        assert!(find(&mut ui, Role::Button, "Go to Dashboard").is_none());
        Ok(())
    }

    #[test]
    fn arrows_and_enter_go_to_the_selected_screen() -> anyhow::Result<()> {
        let (mut ui, _directory) = opened()?;
        let hint = "Select a chat, or create one in the sidebar.";
        assert!(find(&mut ui, Role::Text, hint).is_none());
        // One step down from Dashboard is Chats.
        press(&mut ui, Role::TextField, FIELD, "ArrowDown")?;
        press(&mut ui, Role::TextField, FIELD, "Enter")?;
        assert!(find(&mut ui, Role::Text, hint).is_some());
        Ok(())
    }
}
