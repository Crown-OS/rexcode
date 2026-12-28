//! The command palette: Ctrl+K searches the screens and chats and goes to one.
//! Focus stays in the search field, where the arrow keys move the selection,
//! Enter opens it and Escape closes the palette.

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::kit::dialog;
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::sidebar_activity::agent_of;
use super::theme::typography::{self, Motion, sized};
use super::theme::{self, tone};
use super::{App, set};
use crate::model::Screen;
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
const ROW_HEIGHT: f32 = 36.0;
const LIST_HEIGHT: f32 = ROW_HEIGHT * 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Screen(Screen),
    Chat(ConversationId),
}

#[derive(Clone, Debug, PartialEq)]
struct Destination {
    target: Target,
    label: String,
    /// The agent a chat is bound to, shown beside it. Queries ignore it.
    agent: Option<String>,
    /// The lowercase text that queries match.
    folded: String,
}

impl Destination {
    fn new(target: Target, verb: &str, name: &str) -> Self {
        Self {
            target,
            label: format!("{verb} {name}"),
            agent: None,
            folded: name.to_lowercase(),
        }
    }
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
            dialog(open, move || body(app.clone(), open)),
        ))
    })
}

/// Built each time the palette opens, so nothing is searched while it is closed
/// and every opening starts with an empty query.
pub(super) fn body(app: App, open: Signal<bool>) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let still = Motion::of(cx).reduced(cx);
        let query = cx.signal(String::new());
        let all = cx.signal(Vec::new());
        let results = cx.signal(Vec::<Destination>::new());
        let count = cx.signal(0_usize);
        let revision = cx.signal(0_u64);
        let active = cx.signal(0_usize);
        let handle = ScrollHandle::new(cx);

        let source = app.clone();
        cx.effect(move |runtime| {
            let mut found = ui.chats.with(runtime, |chats| destinations(chats));
            for destination in &mut found {
                if let Target::Chat(id) = destination.target {
                    destination.agent = agent_of(&source, id);
                }
            }
            set(runtime, all, found);
        });
        let mut last_needle = String::new();
        cx.effect(move |runtime| {
            let needle = query.with(runtime, |query| query.trim().to_lowercase());
            let found = all.with(runtime, |all| search(all, &needle));
            let typed = needle != last_needle;
            last_needle = needle;
            if !typed && results.with_untracked(runtime, |shown| *shown == found) {
                return;
            }
            // A new query selects the best match. A changed chat list keeps
            // the selection on the same destination.
            let kept = (!typed)
                .then(|| {
                    let index = active.with_untracked(runtime, |index| *index);
                    let target = results
                        .with_untracked(runtime, |shown| shown.get(index).map(|d| d.target))?;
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
        let list = lazy_list(count, revision, ROW_HEIGHT, move |cx, index| {
            let found = results.with_untracked(cx, |results| results.get(index).cloned());
            vstack(found.map(|found| row(rows.clone(), open, active, index, found))).items_stretch()
        })
        .scroll_handle(handle)
        .h(LIST_HEIGHT);

        let panel = vstack((
            text_field(query, "Search chats and screens")
                .label("Search chats and screens")
                .w_full()
                .on_submit(move |cx, _| {
                    let index = active.with_untracked(cx, |index| *index);
                    let target =
                        results.with_untracked(cx, |results| results.get(index).map(|d| d.target));
                    if let Some(target) = target {
                        go(cx, &submit, open, target);
                    }
                }),
            list,
            hstack((
                text(bind(move |rt| match count.get(rt) {
                    0 => "No results".to_owned(),
                    count => format!("{} of {count}", active.get(rt) + 1),
                }))
                .text_size(sized(12.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
                spacer(),
                button("Close")
                    .label("Close search")
                    .bg(tone(ui.scheme, |p| p.raised))
                    .shortcut(TOGGLE)
                    .on_click(move |cx, _| open.set(cx, false)),
            ))
            .items_center()
            .gap(8.0),
        ))
        .items_stretch()
        .w(420.0)
        .gap(8.0)
        .on_key_down(move |cx, event| {
            if !event.modifiers.is_empty() {
                return;
            }
            let forward = match event.key {
                Key::Named(NamedKey::ArrowDown) => true,
                Key::Named(NamedKey::ArrowUp) => false,
                _ => return,
            };
            event.prevent_default();
            let len = count.with_untracked(cx, |count| *count);
            let index = step(active.with_untracked(cx, |index| *index), len, forward);
            set(cx, active, index);
            handle.ensure_visible(cx, index);
        })
        // The dialog's card names its own font and size.
        .modifier(typography::interface_font("Inter Variable"))
        .text_size(sized(14.0));
        // What is inside would otherwise inherit the card's spring.
        if still {
            panel.transition(Curve::linear(0))
        } else {
            panel
        }
    })
}

fn row(
    app: App,
    open: Signal<bool>,
    active: Signal<usize>,
    index: usize,
    found: Destination,
) -> impl View {
    let ui = app.ui;
    let target = found.target;
    let fill = move |rt: &mut Runtime| {
        let palette = theme::palette(ui.scheme.get(rt));
        if active.get(rt) == index {
            palette.raised
        } else {
            palette.surface
        }
    };
    let choose = button(found.label)
        .value(bind(move |rt| {
            if active.get(rt) == index {
                "Selected".to_owned()
            } else {
                String::new()
            }
        }))
        // The search field keeps focus, so Tab does not walk the results.
        .focusable(false)
        .justify_start()
        .h(ROW_HEIGHT)
        .flex_1()
        .min_w(0.0)
        .bg(bind(fill))
        .on_click(move |cx, _| go(cx, &app, open, target));
    let agent = found.agent.map(|agent| {
        text(agent)
            .truncate()
            .max_w(180.0)
            .px(8.0)
            .text_size(sized(12.0))
            .text_color(tone(ui.scheme, |p| p.muted))
    });
    hstack((choose, agent)).items_center().bg(bind(fill))
}

fn go(cx: &mut Cx, app: &App, open: Signal<bool>, target: Target) {
    app.act(cx, |controller| match target {
        Target::Screen(screen) => controller.show(screen),
        Target::Chat(id) => controller.open(id),
    });
    open.set(cx, false);
}

/// The screens, then the chats in sidebar order.
fn destinations(chats: &[ChatItem]) -> Vec<Destination> {
    let screens = [
        (Screen::Dashboard, "Dashboard"),
        (Screen::Chats, "Chats"),
        (Screen::Files, "Files"),
        (Screen::Terminal, "Terminal"),
        (Screen::Mcp, "MCP"),
    ];
    screens
        .into_iter()
        .map(|(screen, name)| Destination::new(Target::Screen(screen), "Go to", name))
        .chain(
            chats
                .iter()
                .map(|chat| Destination::new(Target::Chat(chat.id), "Open chat", &chat.title)),
        )
        .collect()
}

/// The matches of a lowercase `needle`, best first and otherwise in order.
fn search(all: &[Destination], needle: &str) -> Vec<Destination> {
    let mut found: Vec<(u8, &Destination)> = all
        .iter()
        .filter_map(|d| Some((rank(&d.folded, needle)?, d)))
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, d)| d.clone()).collect()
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
    use ::view::{TaskExecutor, TaskFuture, TaskId};
    use anyhow::{Context, anyhow, bail};
    use crownui::ext::Ui;
    use rexcode_protocol::{Request, Response};

    use super::*;
    use crate::Controller;
    use crate::index::Index;
    use crate::worker::Transport;

    fn matches(names: &[&str], query: &str) -> Vec<String> {
        let all: Vec<Destination> = names
            .iter()
            .map(|name| Destination::new(Target::Screen(Screen::Chats), "Open", name))
            .collect();
        search(&all, query).into_iter().map(|d| d.folded).collect()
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
        let mut ui = Ui::new(super::super::root_with_preferences(
            move || Controller::new(Offline, index, None),
            super::super::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        press(&mut ui, Role::Button, "Search", "Ctrl+K")?;
        Ok((ui, directory))
    }

    #[test]
    fn typing_narrows_the_results() -> anyhow::Result<()> {
        let (mut ui, _directory) = opened()?;
        assert!(find(&mut ui, Role::Button, "Go to Dashboard").is_some());
        let id = find(&mut ui, Role::TextField, FIELD).context("no search field")?;
        ui.perform(id, &UiAction::TypeText { text: "fil".into() })?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_some());
        assert!(find(&mut ui, Role::Button, "Go to Dashboard").is_none());

        ui.perform(id, &UiAction::TypeText { text: "zz".into() })?;
        assert!(find(&mut ui, Role::Button, "Go to Files").is_none());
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
