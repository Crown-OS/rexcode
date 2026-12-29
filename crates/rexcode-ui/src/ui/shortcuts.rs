//! Window shortcuts for moving between chats and screens, and the cheat sheet
//! that lists every shortcut.
//!
//! They are CrownUI element shortcuts, so they come before the focused view,
//! the terminal included, and are inert behind a dialog.

mod models;
pub(super) mod place;

use std::ffi::OsStr;

use crownui::ext::{Key, Keybind, Modifiers, NamedKey, NodeId};
use crownui::kit::{dialog, icon_colored, icons, tooltip};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::markdown::mounted;
use super::theme::typography::{self, sized};
use super::theme::{Look, tone};
use super::{App, accented, set};
use crate::model::Screen;
use crate::new_chat::{Agent, Choice};
use crate::present::{ChatItem, WORKING};

const ALT: Modifiers = Modifiers {
    alt_key: true,
    ..Modifiers::NONE
};
const HELP: Keybind = Keybind {
    key: Key::Named(NamedKey::F(1)),
    modifiers: Modifiers::NONE,
};
const NEW_CHAT: Keybind = Keybind {
    key: Key::Character('n'),
    modifiers: Modifiers {
        ctrl_key: true,
        shift_key: true,
        ..Modifiers::NONE
    },
};
const PREVIOUS_CHAT: Keybind = Keybind {
    key: Key::Named(NamedKey::ArrowUp),
    modifiers: ALT,
};
const NEXT_CHAT: Keybind = Keybind {
    key: Key::Named(NamedKey::ArrowDown),
    modifiers: ALT,
};
/// Alt and a digit, in the order of the sidebar's screens.
const SCREENS: [(char, Screen, &str); 5] = [
    ('1', Screen::Dashboard, "Go to the dashboard"),
    ('2', Screen::Chats, "Go to the chats"),
    ('3', Screen::Files, "Open the files"),
    ('4', Screen::Terminal, "Open the terminal"),
    ('5', Screen::Mcp, "Go to MCP"),
];

/// What the shortcuts need from the rest of the window.
#[derive(Clone, Copy)]
pub(super) struct Keys {
    /// The sidebar's chats, in the order it lists them.
    order: Signal<Vec<ConversationId>>,
    /// The container of the current screen.
    page: Store<Option<NodeId>>,
}

impl Keys {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            order: cx.signal(Vec::new()),
            page: cx.store(None),
        }
    }

    /// Follows the sidebar's filtered and sorted chats.
    pub(super) fn follow(self, cx: &mut Cx, sorted: Signal<Vec<ChatItem>>) {
        cx.effect(move |runtime| {
            let order = sorted.with(runtime, |chats| listing(chats));
            set(runtime, self.order, order);
        });
    }

    fn focus_page(self, cx: &mut Cx) {
        if let Some(node) = self.page.with(cx, |node| *node) {
            cx.request_focus(node);
        }
    }
}

/// The sidebar lists idle chats, then working ones, each newest first. Folded
/// chats are included, and are listed once selected.
fn listing(chats: &[ChatItem]) -> Vec<ConversationId> {
    let newest = |working: bool| {
        chats
            .iter()
            .rev()
            .filter(move |chat| (chat.status == WORKING) == working)
            .map(|chat| chat.id)
    };
    newest(false).chain(newest(true)).collect()
}

/// The chat after or before `selected`, wrapping at both ends. With none of
/// the listed chats selected, the first or the last.
fn neighbor(
    order: &[ConversationId],
    selected: Option<ConversationId>,
    forward: bool,
) -> Option<ConversationId> {
    let last = order.len().checked_sub(1)?;
    let at = order.iter().position(|id| Some(*id) == selected);
    let next = match (at, forward) {
        (Some(at), true) if at < last => at + 1,
        (Some(at), false) if at > 0 => at - 1,
        (_, true) => 0,
        (_, false) => last,
    };
    order.get(next).copied()
}

/// The container of the screens. It holds the keyboard when a screen has
/// nothing of its own that takes it, so that Tab starts inside the page.
pub(super) fn page(app: App, screens: impl View + 'static) -> impl View {
    component(move |cx| {
        let keys = app.ui.keys;
        let node = cx.build(
            vstack(screens)
                .items_stretch()
                .flex_1()
                .min_w(0.0)
                .min_h(0.0)
                .focusable(true)
                .role(Role::Group)
                .label("Page"),
        );
        keys.page.update(cx, |page| *page = Some(node));
        Built(node)
    })
}

/// A view that is already mounted.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

/// Shows `screen`. An attached terminal and a selected chat's draft take the
/// keyboard as they appear; the other screens get it on their container.
fn go(cx: &mut Cx, app: &App, screen: Screen) {
    let (current, selected) = app.ui.chrome.with_untracked(cx, |c| (c.screen, c.selected));
    // The keyboard stays where it is on the screen already shown.
    if current == screen {
        return;
    }
    let grabs = match screen {
        Screen::Terminal => app.terminal.borrow().attached(),
        Screen::Chats => selected.is_some(),
        Screen::Dashboard | Screen::Files | Screen::Mcp => false,
    };
    app.act(cx, |controller| controller.show(screen));
    if !grabs {
        app.ui.keys.focus_page(cx);
    }
}

fn step(cx: &mut Cx, app: &App, forward: bool) {
    let selected = app.ui.chrome.with_untracked(cx, |c| c.selected);
    let next = app
        .ui
        .keys
        .order
        .with_untracked(cx, |order| neighbor(order, selected, forward));
    if let Some(id) = next {
        app.act(cx, |controller| controller.open(id));
    }
}

/// The help button, the dialogs, and the shortcuts that have no button.
pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let scheme = app.ui.scheme;
        let jumps = app.ui.jumps;
        let help = cx.signal(false);
        let naming = app.ui.naming;
        let picks = Picks {
            agent: cx.signal(Some(0)),
            model: cx.signal(String::new()),
            loaded: cx.signal(None),
        };
        // However the dialog closes, keep what was picked in it.
        let keeper = app.clone();
        cx.effect(move |rt| {
            if !naming.get(rt) {
                picks.keep(rt, &keeper);
            }
        });

        let mut unseen = Vec::with_capacity(SCREENS.len() + 3);
        for (digit, screen, name) in SCREENS {
            let app = app.clone();
            let keybind = Keybind {
                key: Key::Character(digit),
                modifiers: ALT,
            };
            unseen.push(
                button(name)
                    .shortcut(keybind)
                    .on_click(move |cx, _| go(cx, &app, screen))
                    .boxed(),
            );
        }
        for (keybind, name, forward) in [
            (PREVIOUS_CHAT, "Previous chat", false),
            (NEXT_CHAT, "Next chat", true),
        ] {
            let app = app.clone();
            unseen.push(
                button(name)
                    .shortcut(keybind)
                    .on_click(move |cx, _| step(cx, &app, forward))
                    .boxed(),
            );
        }
        if app.ui.workspace {
            let new = app.clone();
            unseen.push(
                button("Start blank chat")
                    .shortcut(Keybind {
                        key: Key::Character('n'),
                        modifiers: Modifiers {
                            ctrl_key: true,
                            ..Modifiers::NONE
                        },
                    })
                    .on_click(move |cx, _| {
                        jumps.release(cx);
                        super::workspace::blank(cx, &new);
                    })
                    .boxed(),
            );
        }
        unseen.push(
            button("Name a new chat")
                .shortcut(NEW_CHAT)
                .on_click(move |cx, _| {
                    // The dialog takes the release of Ctrl.
                    jumps.release(cx);
                    naming.set(cx, true);
                })
                .boxed(),
        );

        let creator = app.clone();
        hstack((
            button("?")
                .hidden(app.ui.workspace)
                .w(if app.ui.workspace { 0.0 } else { 28.0 })
                .p(0.0)
                .label("Keyboard shortcuts")
                .shrink(0.0)
                .bg(tone(scheme, |p| p.raised))
                .shortcut(HELP)
                .on_click(move |cx, _| {
                    jumps.release(cx);
                    help.set(cx, true);
                }),
            vstack(unseen).hidden(true).w(0.0).h(0.0),
            dialog(help, move || sheet(app.clone(), help)),
            dialog(naming, move || new_chat(creator.clone(), naming, picks)),
        ))
        .shrink(0.0)
    })
}

/// The agent and model shown in the new chat dialog.
#[derive(Clone, Copy)]
struct Picks {
    /// 0 for the daemon's default, then [`Agent::ALL`].
    agent: Signal<Option<usize>>,
    model: Signal<String>,
    /// The project and choice the dialog opened with, until it is kept.
    loaded: Signal<Option<(Option<u64>, Choice)>>,
}

impl Picks {
    fn show(self, cx: &mut Cx, app: &App) {
        let found = app
            .controller
            .borrow()
            .as_ref()
            .map(|controller| controller.new_chat_choice());
        // What cannot be read is shown unset and, unless changed, not written.
        let (loaded, choice) = match found {
            Some(Ok((project, choice))) => (Some((project, choice.clone())), choice),
            _ => (None, Choice::default()),
        };
        let at = Agent::ALL
            .iter()
            .position(|agent| Some(*agent) == choice.agent)
            .map_or(0, |at| at + 1);
        self.agent.set(cx, Some(at));
        self.model.set(cx, choice.model);
        self.loaded.set(cx, loaded);
    }

    fn choice(self, rt: &mut Runtime) -> Choice {
        let agent = self
            .agent
            .get(rt)
            .and_then(|at| at.checked_sub(1))
            .and_then(|at| Agent::ALL.get(at).copied());
        Choice {
            agent,
            model: self.model.get(rt),
        }
    }

    fn keep(self, cx: &mut Runtime, app: &App) {
        let Some((project, before)) = self.loaded.with_untracked(cx, Clone::clone) else {
            return;
        };
        self.loaded.set(cx, None);
        let choice = self.choice(cx);
        if choice != before
            && let Some(controller) = app.controller.borrow_mut().as_mut()
        {
            controller.remember_new_chat(project, choice);
        }
    }
}

/// Compact provider tabs follow the model picker in Zeron. The selected
/// provider is a preference, so expose the strip as a single radio group.
fn agents(scheme: Signal<Look>, selected: Signal<Option<usize>>) -> impl View {
    const COUNT: usize = Agent::ALL.len() + 1;
    let caption = move |rt: &mut Runtime| {
        selected
            .get(rt)
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| Agent::ALL.get(i))
            .map_or("Daemon default", |agent| agent.name())
            .to_owned()
    };
    let tabs: Vec<_> = std::iter::once(None)
        .chain(Agent::ALL.map(Some))
        .enumerate()
        .map(|(index, agent)| {
            let label = agent.map_or("Daemon default", Agent::name);
            let glyph = match agent {
                Some(agent) => super::provider_mark::mark(agent, 16.0, 1.0).boxed(),
                None => icon_colored(icons::SERVER, 1.7, |theme| theme.text.icon)
                    .size(16.0)
                    .boxed(),
            };
            let tab = vstack((
                hstack(glyph)
                    .size(32.0)
                    .items_center()
                    .justify_center()
                    .rounded(8.0)
                    .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.1)))
                    .active(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.18))),
                vstack(()).w(16.0).h(2.0).rounded(1.0).bg(bind(move |rt| {
                    if selected.get(rt) == Some(index) {
                        super::theme::palette(scheme.get(rt)).accent
                    } else {
                        TRANSPARENT
                    }
                })),
            ))
            .gap(2.0)
            .items_center()
            .cursor(CursorIcon::Pointer)
            .role(Role::RadioButton)
            .label(label)
            .focusable(false)
            .on_click(move |cx, _| selected.set(cx, Some(index)));
            tooltip(
                label,
                mounted(tab, move |cx, id| {
                    cx.bind_checked(id, move |rt| selected.get(rt) == Some(index));
                }),
            )
        })
        .collect();
    let group = hstack((
        hstack(tabs).gap(1.0).shrink(0.0),
        spacer(),
        text(bind(caption))
            .text_size(sized(12.0))
            .text_color(tone(scheme, |p| p.muted))
            .truncate()
            .min_w(0.0),
    ))
    .role(Role::Group)
    .label("Preferred agent")
    .focusable(true)
    .items_center()
    .h(36.0)
    .rounded(8.0)
    .focus_visible(|s| s.ring(2.0, rgb(0x9277b0)))
    .on_key_down(move |cx, event| {
        if !event.modifiers.is_empty() {
            return;
        }
        let current = selected.get(cx).unwrap_or(0);
        let next = match event.key {
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowLeft) => (current + COUNT - 1) % COUNT,
            Key::Named(NamedKey::ArrowDown | NamedKey::ArrowRight) => (current + 1) % COUNT,
            Key::Named(NamedKey::Home) => 0,
            Key::Named(NamedKey::End) => COUNT - 1,
            _ => return,
        };
        event.prevent_default();
        selected.set(cx, Some(next));
    });
    mounted(group, move |cx, id| cx.bind_value(id, caption))
}

fn new_chat(app: App, open: Signal<bool>, picks: Picks) -> impl View {
    component(move |cx| {
        let scheme = app.ui.scheme;
        let title = cx.signal(String::new());
        picks.show(cx, &app);
        let location = place::view(place::current(&app));
        let models = models::view(app.clone(), picks);
        let create = move |cx: &mut Cx| {
            let named = title.get(cx);
            if named.trim().is_empty() {
                return;
            }
            let choice = picks.choice(cx);
            let before = app.ui.chrome.with_untracked(cx, |c| c.selected);
            if choice.binding().is_err() {
                return;
            }
            open.set(cx, false);
            app.act(cx, |controller| {
                controller.show(Screen::Chats);
                controller.create_with_choice(&named, &choice);
            });
            app.ui.folds.adopt(cx, &app, before);
        };
        let submit = create.clone();
        vstack((
            text("New chat")
                .role(Role::Heading)
                .font_semibold()
                .text_size(sized(16.0)),
            location,
            text_field(title, "Chat title")
                .label("Title for the new chat")
                .w_full()
                .on_submit(move |cx, _| submit(cx)),
            agents(scheme, picks.agent),
            text_field(picks.model, "Daemon default")
                .label("Preferred model")
                .w_full(),
            models,
            text(bind(move |rt| match picks.choice(rt).binding() {
                Err(error) => error.to_string(),
                Ok(None) => "Use the current daemon settings.".to_owned(),
                Ok(Some(binding)) => format!(
                    "Requires the {} daemon. Saved for this project.",
                    binding.provider
                ),
            }))
            .text_size(sized(12.0))
            .text_color(tone(scheme, |p| p.muted)),
            hstack((
                spacer(),
                button("Close")
                    .label("Close new chat")
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, _| open.set(cx, false)),
                accented(button("Create chat"), scheme)
                    .disabled(bind(move |rt| {
                        title.with(rt, |title| title.trim().is_empty())
                            || picks.choice(rt).binding().is_err()
                    }))
                    .on_click(move |cx, _| create(cx)),
            ))
            .gap(8.0)
            .items_center(),
        ))
        .items_stretch()
        .w(300.0)
        .gap(8.0)
        .modifier(typography::interface_font("Geist"))
        .text_size(sized(14.0))
    })
}

/// Every shortcut of the window, by group.
fn cheat_sheet(enter_sends: bool) -> [(&'static str, Vec<(String, &'static str)>); 4] {
    let row = |keys: &str, action| (keys.to_owned(), action);
    let mut screens: Vec<_> = SCREENS
        .iter()
        .map(|(digit, _, name)| (format!("Alt+{digit}"), *name))
        .collect();
    screens.extend([
        row("Alt+Left / Alt+Right", "Back / forward"),
        row("Ctrl+K", "Search chats and screens"),
    ]);
    [
        (
            "Chats",
            vec![
                row("Alt+Up / Alt+Down", "Previous / next chat in the sidebar"),
                row("Ctrl+1 to Ctrl+9", "Open a sidebar chat"),
                row("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab"),
                row("Ctrl+W", "Close the tab"),
                row("Ctrl+Shift+N", "New chat"),
                row("Ctrl+L", "Focus the message"),
                row(
                    if enter_sends { "Enter" } else { "Ctrl+Enter" },
                    "Send the message",
                ),
                row("Ctrl+F", "Find in the chat"),
            ],
        ),
        ("Screens", screens),
        (
            "Panels",
            vec![
                row("Ctrl+B", "Hide or show the sidebar"),
                row("Ctrl+`", "Hide or show the terminal panel"),
            ],
        ),
        (
            "General",
            vec![
                row("Tab / Shift+Tab", "Move the keyboard focus"),
                row("Escape", "Close a dialog"),
                row("F1", "Show or hide this list"),
            ],
        ),
    ]
}

fn sheet(app: App, open: Signal<bool>) -> impl View {
    component(move |_| {
        let scheme = app.ui.scheme;
        let enter_sends =
            std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(OsStr::new("ctrl-enter"));
        let groups: Vec<_> = cheat_sheet(enter_sends)
            .into_iter()
            .map(|(group, rows)| {
                let rows: Vec<_> = rows
                    .into_iter()
                    .map(|(keys, action)| {
                        hstack((
                            text(action).flex_1().min_w(0.0),
                            text(keys).text_color(tone(scheme, |p| p.muted)),
                        ))
                        .gap(12.0)
                    })
                    .collect();
                vstack((
                    text(group).font_semibold(),
                    vstack(rows).items_stretch().gap(4.0),
                ))
                .items_stretch()
                .gap(6.0)
            })
            .collect();
        vstack((
            text("Keyboard shortcuts").font_bold(),
            scroll_view(vstack(groups).items_stretch().gap(12.0)).h(360.0),
            button("Close")
                .label("Close shortcuts")
                .bg(tone(scheme, |p| p.raised))
                .shortcut(HELP)
                .on_click(move |cx, _| open.set(cx, false)),
        ))
        .items_stretch()
        .w(420.0)
        .gap(10.0)
        .modifier(typography::interface_font("Geist"))
        .text_size(sized(14.0))
    })
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;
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

    fn id(n: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(n))
    }

    #[test]
    fn chats_are_stepped_through_as_the_sidebar_lists_them() {
        let chats: Vec<_> = (1..=4)
            .map(|n| ChatItem {
                id: id(n),
                title: n.to_string(),
                status: if n == 3 { WORKING } else { "" },
                selected: false,
            })
            .collect();
        assert_eq!(listing(&chats), [id(4), id(2), id(1), id(3)]);
    }

    #[test]
    fn neighbors_wrap_and_start_from_an_end() {
        let order = [id(1), id(2), id(3)];
        assert_eq!(neighbor(&order, Some(id(1)), true), Some(id(2)));
        assert_eq!(neighbor(&order, Some(id(3)), true), Some(id(1)));
        assert_eq!(neighbor(&order, Some(id(1)), false), Some(id(3)));
        assert_eq!(neighbor(&order, None, true), Some(id(1)));
        assert_eq!(neighbor(&order, Some(id(9)), false), Some(id(3)));
        assert_eq!(neighbor(&[], None, true), None);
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

    fn connected() -> anyhow::Result<(Ui, tempfile::TempDir)> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let mut ui = Ui::new(super::super::root_with_preferences(
            move || Controller::new(Offline, index, None),
            super::super::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        ui.complete_task(timers.try_recv()?, Box::new(()));
        Ok((ui, directory))
    }

    fn find(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [900.0, 901.0] {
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

    #[test]
    fn alt_digits_open_screens_and_leave_the_keyboard_in_the_page() -> anyhow::Result<()> {
        let (mut ui, _directory) = connected()?;
        press(&mut ui, Role::Button, "Keyboard shortcuts", "Alt+3")?;
        assert!(find(&mut ui, Role::Button, "Toggle File Tree").is_some());
        let page = find(&mut ui, Role::Group, "Page");
        assert!(page.is_some());
        assert_eq!(ui.focused_semantic_id(), page);

        press(&mut ui, Role::Group, "Page", "Alt+1")?;
        assert!(find(&mut ui, Role::Button, "Toggle File Tree").is_none());
        Ok(())
    }

    #[test]
    fn f1_shows_and_hides_the_cheat_sheet() -> anyhow::Result<()> {
        let (mut ui, _directory) = connected()?;
        assert!(find(&mut ui, Role::Button, "Close shortcuts").is_none());
        press(&mut ui, Role::Button, "Keyboard shortcuts", "F1")?;
        press(&mut ui, Role::Button, "Close shortcuts", "F1")?;
        assert!(find(&mut ui, Role::Button, "Close shortcuts").is_none());
        Ok(())
    }

    #[test]
    fn ctrl_shift_n_asks_for_a_title() -> anyhow::Result<()> {
        let (mut ui, _directory) = connected()?;
        press(&mut ui, Role::Button, "Keyboard shortcuts", "Ctrl+Shift+N")?;
        assert!(find(&mut ui, Role::TextField, "Title for the new chat").is_some());
        Ok(())
    }

    #[test]
    fn keys_pick_a_saved_model_and_provider_together() -> anyhow::Result<()> {
        let (mut ui, directory) = connected()?;
        let index = Index::new(directory.path().join("list.json"));
        for (id, agent) in [(1, Agent::Claude), (2, Agent::Codex)] {
            crate::new_chat::save(
                &index,
                Some(id),
                Choice {
                    agent: Some(agent),
                    model: "same".into(),
                },
            )?;
        }
        press(&mut ui, Role::Button, "Keyboard shortcuts", "Ctrl+Shift+N")?;
        let button = find(&mut ui, Role::Button, "Saved models").context("saved models")?;
        ui.perform(button, &UiAction::Click)?;
        let field = find(&mut ui, Role::TextField, "Search saved models").context("search")?;
        assert_eq!(ui.focused_semantic_id(), Some(field));
        ui.perform(
            field,
            &UiAction::TypeText {
                text: "same".into(),
            },
        )?;
        press(&mut ui, Role::TextField, "Search saved models", "ArrowDown")?;
        press(&mut ui, Role::TextField, "Search saved models", "Enter")?;
        assert!(find(&mut ui, Role::TextField, "Search saved models").is_none());
        assert_eq!(ui.focused_semantic_id(), Some(button));
        assert!(
            find(
                &mut ui,
                Role::Text,
                "Requires the codex daemon. Saved for this project."
            )
            .is_some()
        );
        press(&mut ui, Role::TextField, "Preferred model", "Escape")?;
        assert_eq!(
            crate::new_chat::load(&index, None)?,
            Choice {
                agent: Some(Agent::Codex),
                model: "same".into()
            }
        );
        Ok(())
    }

    #[test]
    fn provider_keys_wrap_and_the_close_button_keeps_the_selection() -> anyhow::Result<()> {
        let (mut ui, directory) = connected()?;
        press(&mut ui, Role::Button, "Keyboard shortcuts", "Ctrl+Shift+N")?;
        let group = find(&mut ui, Role::Group, "Preferred agent").context("agent group")?;
        ui.perform(group, &UiAction::Focus)?;
        press(&mut ui, Role::Group, "Preferred agent", "ArrowLeft")?;
        let close = find(&mut ui, Role::Button, "Close new chat").context("close button")?;
        ui.perform(close, &UiAction::Click)?;
        assert!(find(&mut ui, Role::TextField, "Preferred model").is_none());
        let index = Index::new(directory.path().join("list.json"));
        assert_eq!(
            crate::new_chat::load(&index, None)?.agent,
            Some(Agent::Mock)
        );
        Ok(())
    }

    #[test]
    fn picks_in_the_new_chat_dialog_are_kept_when_it_closes() -> anyhow::Result<()> {
        let (mut ui, directory) = connected()?;
        press(&mut ui, Role::Button, "Keyboard shortcuts", "Ctrl+Shift+N")?;
        let codex = find(&mut ui, Role::RadioButton, "Codex").context("no Codex")?;
        ui.perform(codex, &UiAction::Click)?;
        let model = find(&mut ui, Role::TextField, "Preferred model").context("no model")?;
        ui.perform(model, &UiAction::TypeText { text: "o9".into() })?;
        press(&mut ui, Role::TextField, "Preferred model", "Escape")?;
        assert!(find(&mut ui, Role::TextField, "Preferred model").is_none());

        // As a later launch reads it.
        let index = Index::new(directory.path().join("list.json"));
        assert_eq!(
            crate::new_chat::load(&index, None)?,
            Choice {
                agent: Some(Agent::Codex),
                model: "o9".into(),
            }
        );
        Ok(())
    }
}
