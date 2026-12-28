//! The projects without a chat, folded into one row at the end of the sidebar.
//!
//! The daemon does not say which project a chat belongs to, so this desktop
//! notes it for the chats made from the sidebar: they belong to the listed
//! project that was open. A project is empty while none of its chats is listed
//! and unarchived.

use std::collections::{BTreeMap, BTreeSet};

use crownui::ext::NodeId;
use crownui::kit::{context_menu_at, dialog, menu_item};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use super::markdown::mounted;
use super::projects::Project;
use super::theme::tone;
use super::theme::typography::sized;
use super::{App, accented, set};
use crate::Controller;
use crate::model::Screen;

/// The sidecar of the chat list that keeps [`Saved`].
const EXTENSION: &str = "folds";

/// How many project icons the folded row shows.
const STACK: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    open: bool,
    /// Empty projects are not listed at all.
    hidden: bool,
    /// The project each chat was made in.
    members: Vec<(ConversationId, u64)>,
}

/// What a row of the sidebar list draws for empty projects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Fold {
        count: usize,
        open: bool,
        /// The first few projects, shown while folded.
        stack: Vec<Project>,
    },
    Project(Project),
}

/// The projects with no chat in `active`, in list order.
fn empty<'a>(
    projects: &'a [Project],
    members: &[(ConversationId, u64)],
    active: &BTreeSet<ConversationId>,
) -> Vec<&'a Project> {
    let used: BTreeSet<u64> = members
        .iter()
        .filter(|(chat, _)| active.contains(chat))
        .map(|(_, project)| *project)
        .collect();
    projects
        .iter()
        .filter(|project| !used.contains(&project.id))
        .collect()
}

fn entries(empty: &[&Project], open: bool) -> Vec<Entry> {
    if empty.is_empty() {
        return Vec::new();
    }
    let stack = if open {
        Vec::new()
    } else {
        empty.iter().take(STACK).map(|&p| p.clone()).collect()
    };
    let mut entries = vec![Entry::Fold {
        count: empty.len(),
        open,
        stack,
    }];
    if open {
        entries.extend(empty.iter().map(|&p| Entry::Project(p.clone())));
    }
    entries
}

fn summary(count: usize) -> String {
    let noun = if count == 1 { "project" } else { "projects" };
    format!("{count} empty {noun}")
}

/// What the dialog asks about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Edit(u64),
    Remove(u64),
}

/// Lives as long as the window, so that the fold stays as it was left.
#[derive(Clone, Copy)]
pub(super) struct Folds {
    projects: Signal<Vec<Project>>,
    saved: Signal<Saved>,
    /// The field that names a new chat.
    title: Signal<Option<NodeId>>,
    message: Signal<String>,
    pointer: Signal<Point>,
    menu: Signal<Option<Point>>,
    target: Signal<Option<u64>>,
    ask: Signal<Option<Ask>>,
    asking: Signal<bool>,
    name: Signal<String>,
    icon: Signal<String>,
}

impl Folds {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            projects: cx.signal(Vec::new()),
            saved: cx.signal(Saved::default()),
            title: cx.signal(None),
            message: cx.signal(String::new()),
            pointer: cx.signal(Point::default()),
            menu: cx.signal(None),
            target: cx.signal(None),
            ask: cx.signal(None),
            asking: cx.signal(false),
            name: cx.signal(String::new()),
            icon: cx.signal(String::new()),
        }
    }

    /// Reads what was saved. A damaged file means the defaults.
    pub(super) fn load(self, cx: &mut Cx, controller: &Controller) {
        let Some(index) = controller.index() else {
            return;
        };
        match index.load_sidecar::<Saved>(EXTENSION) {
            Ok(saved) => set(cx, self.saved, saved),
            Err(error) => eprintln!("cannot load the sidebar folds: {error:#}"),
        }
    }

    /// Follows the project list. Cheap while nothing changed.
    pub(super) fn sync(self, cx: &mut Cx, controller: &Controller) {
        let found = &controller.projects().projects;
        if self.projects.with_untracked(cx, |shown| shown != found) {
            self.projects.set(cx, found.clone());
        }
    }

    /// The workspace tree shares the live project list and membership map.
    pub(super) fn tree(self, rt: &mut Runtime) -> (Vec<Project>, BTreeMap<ConversationId, u64>) {
        let projects = self.projects.get(rt);
        let members = self.saved.with(rt, |s| s.members.iter().copied().collect());
        (projects, members)
    }

    /// Applies `change` here and to the file, which is left alone if damaged.
    fn save(self, cx: &mut Cx, app: &App, change: impl Fn(&mut Saved)) {
        self.saved.update(cx, |saved| change(saved));
        let controller = app.controller.borrow();
        if let Some(index) = controller.as_ref().and_then(Controller::index)
            && let Err(error) = index.update_sidecar::<Saved>(EXTENSION, |saved| change(saved))
        {
            eprintln!("cannot save the sidebar folds: {error:#}");
        }
    }

    /// Notes the project of the chat just made, if one was: the selection is
    /// then no longer `before`.
    pub(super) fn adopt(self, cx: &mut Cx, app: &App, before: Option<ConversationId>) {
        let made = app.controller.borrow().as_ref().and_then(|controller| {
            let chat = controller.model().selected()?;
            let root = controller.files().root().canonicalize().ok()?;
            let projects = &controller.projects().projects;
            let project = projects.iter().find(|project| project.root == root)?;
            (before != Some(chat)).then_some((chat, project.id))
        });
        if let Some(made) = made {
            self.save(cx, app, |saved| saved.members.push(made));
        }
    }

    /// Keeps the field where a new chat in a project is named.
    pub(super) fn name_field<V: View>(self, field: V) -> impl View {
        mounted(field, move |cx, node| self.title.set(cx, Some(node)))
    }

    /// The rows for the end of the chat list.
    pub(super) fn rows(self, cx: &mut Cx, app: &App) -> Signal<Vec<Entry>> {
        let ui = app.ui;
        let rows = cx.signal(Vec::new());
        cx.effect(move |runtime| {
            let archived = ui.archived.get(runtime);
            let active: BTreeSet<ConversationId> = ui.chats.with(runtime, |chats| {
                chats
                    .iter()
                    .map(|chat| chat.id)
                    .filter(|id| !archived.contains(id))
                    .collect()
            });
            let (open, hidden, members) = self.saved.with(runtime, |saved| {
                (saved.open, saved.hidden, saved.members.clone())
            });
            let found = if hidden {
                Vec::new()
            } else {
                self.projects.with(runtime, |projects| {
                    entries(&empty(projects, &members, &active), open)
                })
            };
            set(runtime, rows, found);
        });
        rows
    }

    /// Shows or hides empty projects. Absent while there are no projects.
    pub(super) fn toggle(self, app: App) -> impl View {
        let scheme = app.ui.scheme;
        let hidden = move |rt: &mut Runtime| self.saved.with(rt, |saved| saved.hidden);
        button(bind(move |rt| {
            let tick = if hidden(rt) { "" } else { "✓ " };
            format!("{tick}Empty projects")
        }))
        .label(bind(move |rt| {
            let action = if hidden(rt) { "Show" } else { "Hide" };
            format!("{action} empty projects")
        }))
        .text_size(sized(11.0))
        .shrink(0.0)
        .bg(tone(scheme, |p| p.sidebar))
        .text_color(tone(scheme, |p| p.muted))
        .hidden(bind(move |rt| self.projects.with(rt, Vec::is_empty)))
        .on_click(move |cx, _| {
            let hide = !self.saved.with_untracked(cx, |saved| saved.hidden);
            self.save(cx, &app, |saved| saved.hidden = hide);
        })
    }

    /// Opens `id` and leaves the keyboard where its new chat is named.
    fn new_chat(self, cx: &mut Cx, app: &App, id: u64) {
        let result =
            app.controller
                .borrow_mut()
                .as_mut()
                .map(|controller| -> anyhow::Result<bool> {
                    let root = controller.projects().get(id).map(|p| p.root.clone());
                    let Some(root) = root else {
                        anyhow::bail!("That project is no longer in the list.");
                    };
                    let switched = controller.switch_project(&root)?;
                    controller.show(Screen::Chats);
                    Ok(switched)
                });
        match result {
            Some(Ok(switched)) => {
                self.message.set(cx, String::new());
                if switched {
                    // The new project's versions may match the old ones.
                    app.ui.files_version.set(cx, u64::MAX);
                    app.ui.file_text_version.set(cx, u64::MAX);
                }
                app.publish(cx);
                if let Some(node) = self.title.with_untracked(cx, |node| *node) {
                    cx.request_focus(node);
                }
            }
            Some(Err(error)) => self.message.set(cx, format!("{error:#}")),
            None => {}
        }
    }

    fn ask(self, cx: &mut Cx, ask: impl FnOnce(u64) -> Ask) {
        let Some(id) = self.target.with_untracked(cx, |id| *id) else {
            return;
        };
        let found = self
            .projects
            .with_untracked(cx, |projects| projects.iter().find(|p| p.id == id).cloned());
        let Some(project) = found else { return };
        self.name.set(cx, project.name);
        self.icon.set(cx, project.icon);
        self.message.set(cx, String::new());
        self.ask.set(cx, Some(ask(id)));
        self.asking.set(cx, true);
    }

    /// Carries out what the dialog asked, and closes it unless that failed.
    fn confirm(self, cx: &mut Cx, app: &App) {
        let Some(ask) = self.ask.with_untracked(cx, |ask| *ask) else {
            return;
        };
        let (name, icon) = (self.name.get(cx), self.icon.get(cx));
        let result = app.controller.borrow_mut().as_mut().map(|controller| {
            controller.change_projects(|registry| match ask {
                Ask::Edit(id) => registry.edit(id, &name, &icon),
                Ask::Remove(id) => {
                    registry.remove(id);
                    Ok(())
                }
            })
        });
        match result {
            Some(Err(error)) => self.message.set(cx, format!("{error:#}")),
            _ => {
                self.message.set(cx, String::new());
                self.asking.set(cx, false);
                app.publish(cx);
            }
        }
    }

    /// The last failure, the header menu and the dialog.
    pub(super) fn overlays(self, app: App) -> impl View {
        let scheme = app.ui.scheme;
        let choices = move || {
            (
                menu_item("Edit project…").on_click(move |cx, _| self.ask(cx, Ask::Edit)),
                menu_item("Remove…").on_click(move |cx, _| self.ask(cx, Ask::Remove)),
            )
        };
        vstack((
            text(bind(move |rt| self.message.get(rt)))
                .text_size(sized(12.0))
                .text_color(tone(scheme, |p| p.on_warning))
                .bg(tone(scheme, |p| p.warning))
                .hidden(bind(move |rt| self.message.with(rt, String::is_empty))),
            context_menu_at(self.menu, choices),
            dialog(self.asking, move || self.question(app.clone())),
        ))
        .items_stretch()
        .shrink(0.0)
    }

    fn question(self, app: App) -> impl View + use<> {
        component(move |cx| {
            let scheme = app.ui.scheme;
            let ask = self.ask.with_untracked(cx, |ask| *ask);
            let editing = matches!(ask, Some(Ask::Edit(_)));
            let name = self.name.get(cx);
            let title = if editing {
                "Edit project".to_owned()
            } else {
                format!("Remove “{name}”?")
            };
            let save = app.clone();
            let submit = app.clone();
            let fields = if editing {
                vstack((
                    text_field(self.name, "Name")
                        .label("Project name")
                        .w_full()
                        .on_submit(move |cx, _| self.confirm(cx, &submit)),
                    text_field(self.icon, "Icon (first letter if empty)")
                        .label("Project icon")
                        .w_full(),
                ))
                .items_stretch()
                .gap(8.0)
                .boxed()
            } else {
                text(
                    "The folder stays on this computer with all its files. \
                     Rexcode only removes it from the project list.",
                )
                .boxed()
            };
            vstack((
                text(title).role(Role::Heading).font_semibold(),
                fields,
                text(bind(move |rt| self.message.get(rt)))
                    .text_color(tone(scheme, |p| p.on_warning))
                    .hidden(bind(move |rt| self.message.with(rt, String::is_empty))),
                hstack((
                    button("Cancel")
                        .bg(tone(scheme, |p| p.raised))
                        .on_click(move |cx, _| {
                            self.message.set(cx, String::new());
                            self.asking.set(cx, false);
                        }),
                    accented(
                        button(if editing {
                            "Save project"
                        } else {
                            "Remove project"
                        }),
                        scheme,
                    )
                    .on_click(move |cx, _| self.confirm(cx, &save)),
                ))
                .gap(8.0),
            ))
            .items_stretch()
            .w(340.0)
            .gap(12.0)
        })
    }
}

/// A project's icon on its color.
fn chip(project: &Project) -> impl View + use<> {
    text(project.shown_icon())
        .text_size(sized(11.0))
        .bg(rgb(project.hue().rgb()))
        .text_color(rgb(0x10101a))
        .text_center()
        .rounded(6.0)
        .w(20.0)
        .shrink(0.0)
}

/// The view of a row. A row keeps its key, so it never changes its kind.
pub(super) fn row(app: App, folds: Folds, entry: Signal<Entry>) -> impl View {
    component(move |cx| match entry.with_untracked(cx, Clone::clone) {
        Entry::Fold { .. } => fold_row(app, folds, entry).boxed(),
        Entry::Project(_) => project_row(app, folds, entry).boxed(),
    })
}

fn fold_row(app: App, folds: Folds, entry: Signal<Entry>) -> impl View {
    let scheme = app.ui.scheme;
    let read = move |rt: &mut Runtime| {
        entry.with(rt, |entry| match entry {
            Entry::Fold { count, open, .. } => (*count, *open),
            Entry::Project(_) => (0, false),
        })
    };
    let stack = keyed(
        move |rt| {
            entry.with(rt, |entry| match entry {
                Entry::Fold { stack, .. } => stack.clone(),
                Entry::Project(_) => Vec::new(),
            })
        },
        |_, projects: Vec<Project>| {
            hstack(projects.iter().map(chip).collect::<Vec<_>>())
                .gap(2.0)
                .boxed()
        },
    );
    vstack(
        hstack((
            button(bind(move |rt| {
                let (count, open) = read(rt);
                let arrow = if open { "▾" } else { "▸" };
                format!("{arrow} Empty {count}")
            }))
            .label(bind(move |rt| summary(read(rt).0)))
            .justify_start()
            .flex_1()
            .min_w(0.0)
            .text_size(sized(12.0))
            .bg(tone(scheme, |p| p.sidebar))
            .text_color(tone(scheme, |p| p.muted))
            .on_click(move |cx, _| {
                let open = !folds.saved.with_untracked(cx, |saved| saved.open);
                folds.save(cx, &app, |saved| saved.open = open);
            }),
            stack,
        ))
        .items_center()
        .gap(4.0),
    )
    .items_stretch()
    .pb(4.0)
}

fn project_row(app: App, folds: Folds, entry: Signal<Entry>) -> impl View {
    let scheme = app.ui.scheme;
    let project = move |rt: &mut Runtime| {
        entry.with(rt, |entry| match entry {
            Entry::Project(project) => Some(project.clone()),
            Entry::Fold { .. } => None,
        })
    };
    let name = move |rt: &mut Runtime| project(rt).map_or_else(String::new, |p| p.name);
    vstack(
        hstack((
            text(bind(move |rt| {
                project(rt).map_or_else(String::new, |p| p.shown_icon())
            }))
            .text_size(sized(11.0))
            .bg(bind(
                move |rt| rgb(project(rt).map_or(0, |p| p.hue().rgb())),
            ))
            .text_color(rgb(0x10101a))
            .text_center()
            .rounded(6.0)
            .w(20.0)
            .shrink(0.0),
            text(bind(name)).truncate().flex_1().min_w(0.0),
            button("+")
                .label(bind(move |rt| format!("New chat in {}", name(rt))))
                .shrink(0.0)
                .bg(tone(scheme, |p| p.sidebar))
                .text_color(tone(scheme, |p| p.muted))
                .on_click(move |cx, _| {
                    if let Some(project) = project(cx) {
                        folds.new_chat(cx, &app, project.id);
                    }
                }),
        ))
        .items_center()
        .gap(6.0)
        .px(10.0)
        .on_pointer_down(move |cx, event| folds.pointer.set(cx, event.position))
        .on_context_menu(move |cx, event| {
            event.stop_propagation();
            let Some(project) = project(cx) else { return };
            folds.target.set(cx, Some(project.id));
            let at = folds.pointer.with_untracked(cx, |at| *at);
            folds.menu.set(cx, Some(at));
        }),
    )
    .items_stretch()
    .pb(4.0)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn project(id: u64) -> Project {
        Project {
            id,
            name: format!("p{id}"),
            root: format!("/p{id}").into(),
            icon: String::new(),
            color: None,
        }
    }

    fn chat(n: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(n))
    }

    #[test]
    fn only_a_listed_unarchived_chat_fills_a_project() {
        let projects = [project(1), project(2), project(3)];
        let members = [(chat(1), 1), (chat(2), 2)];
        let active = BTreeSet::from([chat(1)]);
        let ids: Vec<_> = empty(&projects, &members, &active)
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, [2, 3]);
    }

    #[test]
    fn the_fold_stacks_five_and_lists_all_when_open() {
        let projects: Vec<_> = (1..=60).map(project).collect();
        let all: Vec<_> = projects.iter().collect();
        assert!(entries(&[], true).is_empty());
        assert!(matches!(
            &entries(&all, false)[..],
            [Entry::Fold { count: 60, open: false, stack }] if stack.len() == STACK
        ));
        let opened = entries(&all, true);
        assert_eq!(opened.len(), 61);
        assert!(matches!(
            &opened[0],
            Entry::Fold { stack, .. } if stack.is_empty()
        ));
        assert_eq!(summary(1), "1 empty project");
        assert_eq!(summary(2), "2 empty projects");
    }
}
