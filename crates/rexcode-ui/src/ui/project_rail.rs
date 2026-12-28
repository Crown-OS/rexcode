//! The middle of the sidebar: the chats in a tree under their projects, then
//! those of no listed project.
//!
//! The daemon does not say which project a chat belongs to, so membership is
//! what `sidebar_empty` noted on this desktop. Archived chats are left out.

use std::collections::{BTreeMap, BTreeSet};

use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use super::projects::Project;
use super::theme::typography::sized;
use super::theme::{palette, tone};
use super::{App, set, sidebar_sort};
use crate::Controller;
use crate::model::Screen;
use crate::present::{ChatItem, WORKING};

/// The sidecar of the chat list that keeps [`Folded`].
const FOLDED: &str = "rail";
/// The group of the chats of no listed project.
const LOOSE: &str = "Chats";

const ROW: f32 = 32.0;
const INSET: f32 = 6.0;
const SQUARE: f32 = 18.0;
/// The width of the tree gutter. Its line is centered under the square.
const GUTTER: f32 = 17.0;
const LINE_AT: f32 = SQUARE / 2.0;

/// Collapsed groups. `None` is the group of no project.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Folded {
    groups: BTreeSet<Option<u64>>,
}

/// Which agent a chat is bound to, for its glyph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Agent {
    Claude,
    Codex,
    Acp,
    #[default]
    Other,
}

impl Agent {
    fn of(provider: &str) -> Self {
        match provider {
            "claude" => Self::Claude,
            "codex" => Self::Codex,
            "acp" => Self::Acp,
            _ => Self::Other,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Acp => "ACP",
            Self::Other => "Agent",
        }
    }

    /// Plain shapes of our own, not the providers' marks.
    fn art(self) -> &'static str {
        match self {
            Self::Claude => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14"><path fill="#000" d="M7 0L8.5 5.5L14 7L8.5 8.5L7 14L5.5 8.5L0 7L5.5 5.5Z"/></svg>"##
            }
            Self::Codex => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14"><path fill="#000" fill-rule="evenodd" d="M7 0L13 3.5V10.5L7 14L1 10.5V3.5ZM7 4L4 5.75V8.25L7 10L10 8.25V5.75Z"/></svg>"##
            }
            Self::Acp => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14"><path fill="#000" d="M7 0L14 7L7 14L0 7Z"/></svg>"##
            }
            Self::Other => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14"><circle fill="#000" cx="7" cy="7" r="4"/></svg>"##
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Heading {
    /// `None` is the group of no project.
    project: Option<u64>,
    name: String,
    /// The initial and color of the square. The loose group has none.
    square: Option<(String, u32)>,
    open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Heading(Heading),
    Chat {
        chat: ChatItem,
        agent: Agent,
        /// Ends the tree line of its group.
        last: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Heading(Option<u64>),
    Chat(ConversationId),
}

fn row_key(row: &Row) -> RowKey {
    match row {
        Row::Heading(heading) => RowKey::Heading(heading.project),
        Row::Chat { chat, .. } => RowKey::Chat(chat.id),
    }
}

/// Arranges `chats`, given with the one to list first at the end. Every project
/// gets a heading; the loose group only when it has chats. A collapsed group
/// keeps just its selected chat.
fn arrange(
    chats: &[ChatItem],
    projects: &[Project],
    members: &BTreeMap<ConversationId, u64>,
    agents: &BTreeMap<ConversationId, Agent>,
    folded: &BTreeSet<Option<u64>>,
) -> Vec<Row> {
    let places: BTreeMap<u64, usize> = projects
        .iter()
        .enumerate()
        .map(|(at, project)| (project.id, at))
        .collect();
    let mut groups = vec![Vec::new(); projects.len() + 1];
    for chat in chats.iter().rev() {
        let at = members
            .get(&chat.id)
            .and_then(|project| places.get(project))
            .copied()
            .unwrap_or(projects.len());
        groups[at].push(chat);
    }
    let mut rows = Vec::with_capacity(chats.len() + groups.len());
    for (at, mut group) in groups.into_iter().enumerate() {
        let project = projects.get(at);
        if project.is_none() && group.is_empty() {
            continue;
        }
        let id = project.map(|p| p.id);
        let open = !folded.contains(&id);
        rows.push(Row::Heading(Heading {
            project: id,
            name: project.map_or_else(|| LOOSE.to_owned(), |p| p.name.clone()),
            square: project.map(|p| (p.shown_icon(), p.hue().rgb())),
            open,
        }));
        group.retain(|chat| open || chat.selected);
        let count = group.len();
        rows.extend(group.into_iter().enumerate().map(|(n, chat)| Row::Chat {
            chat: chat.clone(),
            agent: agents.get(&chat.id).copied().unwrap_or_default(),
            last: n + 1 == count,
        }));
    }
    rows
}

/// What is read from the controller.
#[derive(Clone, Default, PartialEq)]
struct Source {
    projects: Vec<Project>,
    members: BTreeMap<ConversationId, u64>,
    agents: BTreeMap<ConversationId, Agent>,
}

fn follow(cx: &mut Cx, app: &App, folded: Signal<BTreeSet<Option<u64>>>) -> Signal<Source> {
    let ui = app.ui;
    let controller = app.controller.clone();
    let source = cx.signal(Source::default());
    let mut loaded = false;
    cx.effect(move |runtime| {
        // Subscribe to chrome only until the controller is available.
        if loaded {
            return;
        }
        ui.chrome.with(runtime, |_| ());
        let Ok(controller) = controller.try_borrow() else {
            return;
        };
        let Some(controller) = controller.as_ref() else {
            return;
        };
        loaded = true;
        if let Some(index) = controller.index() {
            match index.load_sidecar::<Folded>(FOLDED) {
                Ok(saved) => set(runtime, folded, saved.groups),
                Err(error) => eprintln!("cannot load the collapsed projects: {error:#}"),
            }
        }
    });
    let controller = app.controller.clone();
    cx.effect(move |runtime| {
        let (projects, members) = ui.folds.tree(runtime);
        let agents = ui.chats.with(runtime, |chats| {
            let Ok(controller) = controller.try_borrow() else {
                return BTreeMap::new();
            };
            let Some(controller) = controller.as_ref() else {
                return BTreeMap::new();
            };
            chats
                .iter()
                .filter_map(|chat| {
                    let binding = controller.model().conversation(chat.id)?.binding()??;
                    Some((chat.id, Agent::of(&binding.provider)))
                })
                .collect()
        });
        let found = Source {
            projects,
            members,
            agents,
        };
        set(runtime, source, found);
    });
    source
}

fn toggle(cx: &mut Cx, app: &App, folded: Signal<BTreeSet<Option<u64>>>, group: Option<u64>) {
    let close = !folded.with_untracked(cx, |folded| folded.contains(&group));
    let change = move |groups: &mut BTreeSet<Option<u64>>| {
        if close {
            groups.insert(group);
        } else {
            groups.remove(&group);
        }
    };
    folded.update(cx, change);
    let controller = app.controller.borrow();
    if let Some(index) = controller.as_ref().and_then(Controller::index)
        && let Err(error) =
            index.update_sidecar::<Folded>(FOLDED, |saved| change(&mut saved.groups))
    {
        eprintln!("cannot save the collapsed projects: {error:#}");
    }
}

/// The "Projects" label over the tree of projects and chats.
pub(super) fn list(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let active = cx.signal(Vec::new());
        cx.effect(move |runtime| {
            let archived = ui.archived.get(runtime);
            let found = ui.chats.with(runtime, |chats| {
                chats
                    .iter()
                    .filter(|chat| !archived.contains(&chat.id))
                    .cloned()
                    .collect()
            });
            set(runtime, active, found);
        });
        let sorted = sidebar_sort::sorted(cx, &app, active);
        app.ui.keys.follow(cx, sorted);
        let folded = cx.signal(BTreeSet::new());
        let source = follow(cx, &app, folded);
        let rows = cx.signal(Vec::new());
        cx.effect(move |runtime| {
            let folded = folded.get(runtime);
            let found = runtime.with2(sorted, source, |chats, source| {
                arrange(
                    chats,
                    &source.projects,
                    &source.members,
                    &source.agents,
                    &folded,
                )
            });
            set(runtime, rows, found);
        });

        let row_app = app.clone();
        let tree = variable_list(rows, row_key, ROW, move |cx, row: Signal<Row>| {
            match row.with_untracked(cx, Clone::clone) {
                Row::Heading(_) => heading_row(row_app.clone(), row, folded).boxed(),
                Row::Chat { .. } => chat_row(row_app.clone(), row).boxed(),
            }
        })
        .flex_1()
        .min_h(0.0);

        vstack((header(app.clone()), tree))
            .items_stretch()
            .flex_1()
            .min_h(0.0)
    })
}

/// The label, and the way to add a project: the list kept in Files.
fn header(app: App) -> impl View {
    let scheme = app.ui.scheme;
    hstack((
        text("Projects")
            .pl(2.0)
            .role(Role::Heading)
            .text_size(sized(11.0))
            .text_color(tone(scheme, |p| p.tertiary))
            .flex_1()
            .min_w(0.0),
        button("+")
            .label("Add a project in Files")
            .px(6.0)
            .py(0.0)
            .shrink(0.0)
            .bg(tone(scheme, |p| p.sidebar))
            .text_color(tone(scheme, |p| p.muted))
            .on_click(move |cx, _| app.act(cx, |controller| controller.show(Screen::Files))),
    ))
    .items_center()
    .h(24.0)
    .px(INSET)
    .shrink(0.0)
}

fn heading_row(app: App, row: Signal<Row>, folded: Signal<BTreeSet<Option<u64>>>) -> impl View {
    let scheme = app.ui.scheme;
    let read = move |rt: &mut Runtime| {
        row.with(rt, |row| match row {
            Row::Heading(heading) => Some(heading.clone()),
            Row::Chat { .. } => None,
        })
    };
    let square = move |rt: &mut Runtime| read(rt).and_then(|heading| heading.square);
    hstack((
        hstack(
            text(bind(move |rt| {
                square(rt).map_or_else(|| "#".to_owned(), |(initial, _)| initial)
            }))
            .text_size(sized(11.0))
            .font_medium(),
        )
        .items_center()
        .justify_center()
        .w(SQUARE)
        .h(SQUARE)
        .shrink(0.0)
        .rounded(5.0)
        .text_size(sized(10.0))
        .text_center()
        .bg(bind(move |rt| match square(rt) {
            Some((_, color)) => rgb(color),
            None => palette(scheme.get(rt)).raised,
        }))
        .text_color(bind(move |rt| match square(rt) {
            Some(_) => rgb(0x10101a),
            None => palette(scheme.get(rt)).muted,
        })),
        text(bind(move |rt| {
            read(rt).map_or_else(String::new, |heading| heading.name)
        }))
        .truncate()
        .flex_1()
        .min_w(0.0)
        .text_size(sized(12.5))
        .font_medium(),
        text(bind(move |rt| {
            let open = read(rt).is_some_and(|heading| heading.open);
            if open { "" } else { "▸" }.to_owned()
        }))
        .text_size(sized(10.0))
        .text_color(tone(scheme, |p| p.muted))
        .shrink(0.0),
    ))
    .items_center()
    .gap(6.0)
    .h(ROW)
    .px(INSET)
    .cursor(CursorIcon::Pointer)
    .role(Role::Button)
    .focusable(true)
    .label(bind(move |rt| {
        read(rt).map_or_else(String::new, |heading| {
            let action = if heading.open { "Collapse" } else { "Expand" };
            format!("{action} {}", heading.name)
        })
    }))
    .on_click(move |cx, _| {
        if let Some(heading) = read(cx) {
            toggle(cx, &app, folded, heading.project);
        }
    })
}

fn chat_row(app: App, row: Signal<Row>) -> impl View {
    let ui = app.ui;
    let scheme = ui.scheme;
    // Status, activity and selection updates borrow the row. Only the visible
    // text and accessibility label need owned copies of the title.
    let read = move |rt: &mut Runtime| {
        row.with(rt, |row| match row {
            Row::Chat { chat, agent, last } => {
                Some((chat.id, chat.selected, chat.status, *agent, *last))
            }
            Row::Heading(_) => None,
        })
    };
    let id = move |rt: &mut Runtime| read(rt).map(|(id, ..)| id);
    let title = move |rt: &mut Runtime| {
        row.with(rt, |row| match row {
            Row::Chat { chat, .. } => chat.title.clone(),
            Row::Heading(_) => String::new(),
        })
    };
    let selected = move |rt: &mut Runtime| read(rt).is_some_and(|(_, selected, ..)| selected);
    let line = move || vstack(()).absolute().bg(tone(scheme, |p| p.border));
    let gutter = vstack((
        line().left(LINE_AT).top(0.0).w(1.0).h(bind(move |rt| {
            let last = read(rt).is_some_and(|(.., last)| last);
            if last { ROW / 2.0 } else { ROW }
        })),
        line()
            .left(LINE_AT)
            .top(ROW / 2.0)
            .w(GUTTER - LINE_AT - 2.0)
            .h(1.0),
    ))
    .relative()
    .w(GUTTER)
    .h(ROW)
    .shrink(0.0);
    let glyph = keyed(
        move |rt| read(rt).map(|(.., agent, _)| agent).unwrap_or_default(),
        move |_, agent: Agent| {
            icon(
                agent.art(),
                bind(move |rt| {
                    if agent == Agent::Claude {
                        rgb(0xcc795d)
                    } else {
                        palette(scheme.get(rt)).tertiary
                    }
                }),
            )
            .label(agent.name())
            .w(14.0)
            .h(14.0)
            .boxed()
        },
    )
    .shrink(0.0);
    // Working chats are marked with a dot; an unconfirmed one says so.
    let status = text(bind(move |rt| {
        match read(rt).map_or("", |(_, _, status, ..)| status) {
            "" => String::new(),
            WORKING => "●".to_owned(),
            other => other.to_owned(),
        }
    }))
    .label(bind(move |rt| {
        read(rt).map_or_else(String::new, |(_, _, status, ..)| status.to_owned())
    }))
    .text_size(sized(10.0))
    .text_color(tone(scheme, |p| p.accent))
    .shrink(0.0);
    let age = text(bind(move |rt| {
        let Some(id) = id(rt) else {
            return String::new();
        };
        ui.ages.with(rt, |ages| {
            ages.get(&id).map(ToString::to_string).unwrap_or_default()
        })
    }))
    .text_size(sized(10.0))
    .text_color(tone(scheme, |p| p.tertiary))
    .shrink(0.0);
    let face = hstack((
        glyph,
        text(bind(title))
            .truncate()
            .flex_1()
            .min_w(0.0)
            .text_color(bind(move |rt| {
                let palette = palette(scheme.get(rt));
                let past = id(rt).is_some_and(|id| ui.ages.with(rt, |ages| ages.contains_key(&id)));
                if past
                    && !selected(rt)
                    && read(rt).is_some_and(|(_, _, status, ..)| status.is_empty())
                {
                    palette.muted
                } else {
                    palette.text
                }
            }))
            .text_size(sized(12.0)),
        status,
        age,
    ))
    .items_center()
    .gap(8.0)
    .px(6.0)
    .h(ROW)
    .flex_1()
    .min_w(0.0)
    .rounded(8.0)
    .bg(bind(move |rt| {
        let palette = palette(scheme.get(rt));
        if selected(rt) {
            palette.raised
        } else {
            palette.sidebar
        }
    }))
    .cursor(CursorIcon::Pointer)
    .role(Role::Button)
    .focusable(true)
    .label(bind(title))
    .on_click(move |cx, _| {
        if let Some(id) = id(cx) {
            app.act(cx, |controller| {
                controller.show(Screen::Chats);
                controller.open(id);
            });
        }
    });
    hstack((gutter, face)).h(ROW).px(INSET)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn chat(n: u128, selected: bool) -> ChatItem {
        ChatItem {
            id: ConversationId::new(NonZeroU128::MIN.saturating_add(n)),
            title: n.to_string(),
            status: "",
            selected,
        }
    }

    fn project(id: u64, name: &str) -> Project {
        Project {
            id,
            name: name.into(),
            root: format!("/{name}").into(),
            icon: String::new(),
            color: None,
        }
    }

    /// Heading names, and chat titles with `.` or, for the last of a group, `'`.
    fn shown(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Heading(heading) => heading.name.clone(),
                Row::Chat { chat, last, .. } => {
                    format!("{}{}", chat.title, if *last { "'" } else { "." })
                }
            })
            .collect()
    }

    fn members(pairs: &[(u128, u64)]) -> BTreeMap<ConversationId, u64> {
        pairs
            .iter()
            .map(|&(n, project)| (chat(n, false).id, project))
            .collect()
    }

    #[test]
    fn chats_sit_under_their_projects_and_the_rest_come_last() {
        let projects = [
            project(2, "Atlas"),
            project(1, "Borealis"),
            project(3, "Ember"),
        ];
        let chats: Vec<_> = (1..=4).map(|n| chat(n, false)).collect();
        // Chat 4 is of a project that was removed.
        let members = members(&[(1, 2), (2, 1), (3, 2), (4, 9)]);
        let rows = arrange(
            &chats,
            &projects,
            &members,
            &BTreeMap::new(),
            &BTreeSet::new(),
        );
        assert_eq!(
            shown(&rows),
            [
                "Atlas", "3.", "1'", "Borealis", "2'", "Ember", "Chats", "4'"
            ]
        );
    }

    #[test]
    fn a_collapsed_group_keeps_only_the_selected_chat() {
        let projects = [project(1, "Atlas")];
        let chats = [
            chat(1, false),
            chat(2, true),
            chat(3, false),
            chat(4, false),
        ];
        let members = members(&[(1, 1), (2, 1), (3, 1)]);
        let folded = BTreeSet::from([Some(1), None]);
        let rows = arrange(&chats, &projects, &members, &BTreeMap::new(), &folded);
        assert_eq!(shown(&rows), ["Atlas", "2'", "Chats"]);
    }

    #[test]
    fn nothing_listed_without_projects_or_chats() {
        let rows = arrange(
            &[],
            &[],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
        );
        assert!(rows.is_empty());
    }

    #[test]
    fn providers_have_their_own_glyphs() {
        let agents = ["claude", "codex", "acp", "mock"].map(Agent::of);
        assert_eq!(
            agents,
            [Agent::Claude, Agent::Codex, Agent::Acp, Agent::Other]
        );
        let art: BTreeSet<_> = agents.iter().map(|agent| agent.art()).collect();
        assert_eq!(art.len(), agents.len());
    }
}
