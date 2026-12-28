//! The `/` command picker of the primary composer. It runs local actions of
//! the app only; nothing here is sent to the assistant.
//!
//! A draft that is nothing but `/` and a name is a command being typed. It is
//! not sent until the list is put away with Escape, so that a mistyped name
//! never reaches the assistant. A `/` anywhere else is ordinary text.

use crownui::ext::{Key, Keybind, Modifiers, NamedKey};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, set};
use super::file_mentions::Completion;
use super::find::Find;
use crate::model::Screen;

/// Rows listed at once. The arrows scroll to the others.
const SHOWN: usize = 8;
/// A longer word after `/` is not a command name.
const MAX_QUERY: usize = 32;

/// What choosing a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Show(Screen),
    ClearSearch,
    ChooseSplit,
    Split(ConversationId),
    /// Asks first.
    AskInterrupt,
    Interrupt,
    Cancel,
}

/// Which list is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Commands,
    Interrupt,
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    action: Action,
    label: String,
}

impl Row {
    fn new(action: Action, label: impl Into<String>) -> Self {
        Self {
            action,
            label: label.into(),
        }
    }
}

/// What can be done at the moment.
#[derive(Default)]
struct Available {
    interrupt: bool,
    search: bool,
    /// The chats that can be opened alongside.
    split: Vec<(ConversationId, String)>,
}

/// The first of the `shown` rows to list, so that row `chosen` of `count` is
/// among them. The list moves from `first` only as far as that takes.
pub(super) fn reveal(first: usize, chosen: usize, count: usize, shown: usize) -> usize {
    first
        .clamp((chosen + 1).saturating_sub(shown), chosen)
        .min(count.saturating_sub(shown))
}

/// The command name being typed, if `draft` is nothing but that.
fn query(draft: &str) -> Option<&str> {
    let name = draft.strip_prefix('/')?;
    (name.len() <= MAX_QUERY && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'))
        .then_some(name)
}

/// The rows of `stage`. Commands are narrowed by `query`, those starting with
/// it first.
fn rows(stage: Stage, query: &str, available: Available) -> Vec<Row> {
    match stage {
        // Cancel comes first, so that a second Enter does not interrupt.
        Stage::Interrupt => vec![
            Row::new(Action::Cancel, "Cancel"),
            Row::new(Action::Interrupt, "Interrupt the running turn"),
        ],
        Stage::Split => available
            .split
            .into_iter()
            .map(|(id, title)| Row::new(Action::Split(id), title))
            .collect(),
        Stage::Commands => {
            let query = query.to_ascii_lowercase();
            let commands = [
                (true, "files", "Open files", Action::Show(Screen::Files)),
                (
                    true,
                    "dashboard",
                    "Open the dashboard",
                    Action::Show(Screen::Dashboard),
                ),
                (
                    true,
                    "terminal",
                    "Open the terminal",
                    Action::Show(Screen::Terminal),
                ),
                (true, "mcp", "Open MCP servers", Action::Show(Screen::Mcp)),
                (
                    !available.split.is_empty(),
                    "split",
                    "Open a chat alongside",
                    Action::ChooseSplit,
                ),
                (
                    available.search,
                    "clear-search",
                    "Clear and close find",
                    Action::ClearSearch,
                ),
                (
                    available.interrupt,
                    "interrupt",
                    "Interrupt the running turn…",
                    Action::AskInterrupt,
                ),
            ];
            let mut found: Vec<_> = commands
                .into_iter()
                .filter(|(offered, name, ..)| *offered && name.contains(&query))
                .collect();
            found.sort_by_key(|(_, name, ..)| !name.starts_with(&query));
            found
                .into_iter()
                .map(|(_, name, about, action)| Row::new(action, format!("/{name} · {about}")))
                .collect()
        }
    }
}

/// The state of one composer's picker.
#[derive(Clone, Copy)]
pub(super) struct Commands {
    id: ConversationId,
    draft: Signal<String>,
    find: Find,
    dismissed: Signal<bool>,
    stage: Signal<Stage>,
    selected: Signal<usize>,
}

impl Commands {
    pub(super) fn new(cx: &mut Cx, app: &App, id: ConversationId, find: Find) -> Self {
        let commands = Self {
            id,
            draft: app.ui.draft,
            find,
            dismissed: cx.signal(false),
            stage: cx.signal(Stage::default()),
            selected: cx.signal(0),
        };
        let typed = cx.memo(move |rt| commands.draft.with(rt, |d| query(d).map(str::to_owned)));
        cx.effect(move |rt| {
            let gone = typed.with(rt, Option::is_none);
            set(rt, commands.stage, Stage::Commands);
            set(rt, commands.selected, 0);
            if gone {
                set(rt, commands.dismissed, false);
            }
        });
        let chrome = app.ui.chrome;
        cx.effect(move |rt| {
            // Nothing is left to confirm once the turn has ended.
            if !chrome.with(rt, |c| c.can_interrupt) && commands.stage.get(rt) == Stage::Interrupt {
                commands.stage.set(rt, Stage::Commands);
                set(rt, commands.selected, 0);
            }
        });
        commands
    }

    /// Whether the draft is a command being typed, which must not be sent.
    pub(super) fn holds(self, cx: &Cx) -> bool {
        !self.dismissed.with_untracked(cx, |dismissed| *dismissed)
            && self
                .draft
                .with_untracked(cx, |draft| query(draft).is_some())
    }

    fn listed(self, rt: &mut Runtime) -> bool {
        !self.dismissed.get(rt) && self.draft.with(rt, |draft| query(draft).is_some())
    }

    fn go(self, rt: &mut Runtime, stage: Stage) {
        set(rt, self.selected, 0);
        set(rt, self.stage, stage);
    }
}

fn choose(cx: &mut Cx, app: &App, commands: Commands, completion: Completion, action: Action) {
    if !commands.holds(cx) {
        return;
    }
    match action {
        Action::ChooseSplit => return commands.go(cx, Stage::Split),
        Action::AskInterrupt => return commands.go(cx, Stage::Interrupt),
        Action::Cancel => return commands.go(cx, Stage::Commands),
        Action::Interrupt if !app.ui.chrome.with_untracked(cx, |c| c.can_interrupt) => return,
        Action::ClearSearch => commands.find.close(cx),
        Action::Show(_) | Action::Split(_) | Action::Interrupt => {}
    }
    app.act(cx, |controller| {
        // The draft belongs to the selected chat, which must still be this one.
        if controller.model().selected() != Some(commands.id) {
            return;
        }
        controller.set_draft(String::new());
        match action {
            Action::Show(screen) => controller.show(screen),
            Action::Split(id) => controller.open_beside(id),
            Action::Interrupt => controller.interrupt_chat(commands.id),
            Action::ClearSearch | Action::ChooseSplit | Action::AskInterrupt | Action::Cancel => {}
        }
    });
    // These leave this composer in place: built again, its text area has the
    // focus. The others replace it.
    if matches!(action, Action::Interrupt | Action::ClearSearch) {
        completion.generation.update(cx, |g| *g = g.wrapping_add(1));
    }
}

fn key(named: NamedKey) -> Keybind {
    Keybind {
        key: Key::Named(named),
        modifiers: Modifiers::NONE,
    }
}

/// A button of the list. A press leaves the keyboard with the draft.
fn button_row(app: &App, label: String) -> Element<impl crownui::ext::Kind + use<>> {
    button(label)
        .text_size(sized(12.0))
        .bg(tone(app.ui.scheme, |p| p.surface))
        .on_pointer_down(|_, event| event.prevent_default())
}

/// The list. Its keys work only while the draft has the keyboard, and then come
/// before the text area's own.
pub(super) fn menu(app: App, commands: Commands, completion: Completion) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let found = cx.memo(move |rt| {
            if !commands.listed(rt) {
                return Vec::new();
            }
            let stage = commands.stage.get(rt);
            let mut chats = ui.chats.with(rt, |chats| {
                chats
                    .iter()
                    .filter(|chat| !chat.selected && chat.id != commands.id)
                    .map(|chat| (chat.id, chat.title.clone()))
                    .collect::<Vec<_>>()
            });
            ui.archived.with(rt, |archived| {
                chats.retain(|(id, _)| !archived.contains(id))
            });
            chats.retain(|&(id, _)| ui.panes.accepts(rt, id));
            let available = Available {
                interrupt: ui.chrome.with(rt, |c| c.can_interrupt),
                search: commands.find.is_open(rt),
                split: chats,
            };
            commands.draft.with(rt, |draft| {
                rows(stage, query(draft).unwrap_or_default(), available)
            })
        });
        keyed(
            move |rt| commands.listed(rt),
            move |_, listed| {
                if !listed {
                    return vstack(()).display_none().boxed();
                }
                panel(app.clone(), commands, completion, found).boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .shrink(0.0)
    })
}

fn panel(app: App, commands: Commands, completion: Completion, found: Memo<Vec<Row>>) -> impl View {
    let ui = app.ui;
    let note = text(bind(move |rt| {
        let empty = found.with(rt, Vec::is_empty);
        match commands.stage.get(rt) {
            Stage::Interrupt => "Interrupt the running turn?",
            Stage::Split if empty => "No chat can be opened alongside",
            Stage::Split => "Open which chat alongside?",
            Stage::Commands if empty => "No matching command. Esc keeps it as message text.",
            Stage::Commands => "Commands (run here, never sent)",
        }
        .to_owned()
    }))
    .text_size(sized(11.0))
    .text_color(tone(ui.scheme, |p| p.muted));
    // Where the list is scrolled to. A new list or query selects row 0, which
    // brings it back to the top.
    let mut first = 0;
    let rows = keyed(
        move |rt| {
            (
                found.with(rt, Clone::clone),
                commands.selected.get(rt),
                completion.focused().get(rt),
            )
        },
        move |_, (found, selected, focused)| {
            let count = found.len();
            let chosen = selected.min(count.saturating_sub(1));
            first = reveal(first, chosen, count, SHOWN);
            let listed: Vec<_> = found
                .into_iter()
                .enumerate()
                .skip(first)
                .take(SHOWN)
                .map(|(index, row)| {
                    let app = app.clone();
                    let action = row.action;
                    let view = button_row(&app, row.label.clone())
                        .label(row.label)
                        .justify_start()
                        .value(if index == chosen { "Selected" } else { "" }.to_owned());
                    let view = if index != chosen {
                        view
                    } else if focused {
                        view.bg(tone(app.ui.scheme, |p| p.raised))
                            .shortcut(key(NamedKey::Enter))
                    } else {
                        view.bg(tone(app.ui.scheme, |p| p.raised))
                    };
                    view.on_click(move |cx, event| {
                        event.stop_propagation();
                        choose(cx, &app, commands, completion, action);
                    })
                })
                .collect();
            let step = |shown: &str, name: &str, named, by: usize| {
                let next = (chosen + by) % count.max(1);
                let view = button_row(&app, shown.into()).label(name.to_owned());
                let view = if focused {
                    view.shortcut(key(named))
                } else {
                    view
                };
                view.on_click(move |cx, event| {
                    event.stop_propagation();
                    commands.selected.set(cx, next);
                })
            };
            let dismiss = button_row(&app, "Dismiss (Esc)".into()).label("Dismiss command list");
            let dismiss = if focused {
                dismiss.shortcut(key(NamedKey::Escape))
            } else {
                dismiss
            };
            let dismiss = dismiss.on_click(move |cx, event| {
                event.stop_propagation();
                if commands.stage.with_untracked(cx, |s| *s == Stage::Commands) {
                    commands.dismissed.set(cx, true);
                } else {
                    commands.go(cx, Stage::Commands);
                }
            });
            vstack((
                vstack(listed).items_stretch().gap(2.0),
                hstack((
                    step("↑", "Previous command", NamedKey::ArrowUp, count.max(1) - 1),
                    step("↓", "Next command", NamedKey::ArrowDown, 1),
                    dismiss,
                ))
                .gap(4.0),
            ))
            .items_stretch()
            .gap(2.0)
        },
    );
    vstack((note, rows))
        .role(Role::Group)
        .label("Commands")
        .items_stretch()
        .gap(2.0)
        .p(6.0)
        .rounded(8.0)
        .border(1.0)
        .border_color(tone(ui.scheme, |p| p.border))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn actions(stage: Stage, query: &str, available: Available) -> Vec<Action> {
        rows(stage, query, available)
            .into_iter()
            .map(|row| row.action)
            .collect()
    }

    #[test]
    fn only_a_draft_that_is_one_slash_word_is_a_command() {
        assert_eq!(query("/"), Some(""));
        assert_eq!(query("/clear-se"), Some("clear-se"));
        for draft in [
            "",
            "a /files",
            " /files",
            "/files now",
            "/files\n",
            "/usr/bin",
            "//",
        ] {
            assert_eq!(query(draft), None, "{draft:?}");
        }
        assert_eq!(query(&format!("/{}", "a".repeat(MAX_QUERY + 1))), None);
    }

    #[test]
    fn unavailable_commands_are_left_out_and_prefixes_come_first() {
        let none = actions(Stage::Commands, "", Available::default());
        assert_eq!(none.len(), 4);
        assert!(!none.contains(&Action::AskInterrupt));
        let all = Available {
            interrupt: true,
            search: true,
            split: vec![(ConversationId::new(NonZeroU128::MIN), "Other".into())],
        };
        assert_eq!(actions(Stage::Commands, "", all).len(), 7);
        assert_eq!(
            actions(Stage::Commands, "D", Available::default()),
            [Action::Show(Screen::Dashboard)]
        );
        assert_eq!(
            actions(Stage::Commands, "m", Available::default())[0],
            Action::Show(Screen::Mcp)
        );
        assert!(actions(Stage::Commands, "zzz", Available::default()).is_empty());
    }

    #[test]
    fn the_list_scrolls_only_as_far_as_the_chosen_row_needs() {
        let mut first = 0;
        // Down past the end, round to the top, round to the end and back up.
        for (chosen, expected) in [
            (0, 0),
            (7, 0),
            (8, 1),
            (9, 2),
            (0, 0),
            (9, 2),
            (3, 2),
            (2, 2),
            (1, 1),
        ] {
            first = reveal(first, chosen, 10, SHOWN);
            assert_eq!(first, expected, "row {chosen}");
        }
        // A shorter list leaves no rows empty.
        assert_eq!(reveal(2, 2, 3, SHOWN), 0);
        assert_eq!(reveal(5, 0, 0, SHOWN), 0);
    }

    #[test]
    fn interrupting_is_never_the_default_and_never_immediate() {
        let running = || Available {
            interrupt: true,
            ..Available::default()
        };
        assert_eq!(
            actions(Stage::Commands, "int", running()),
            [Action::AskInterrupt]
        );
        assert_eq!(
            actions(Stage::Interrupt, "int", running()),
            [Action::Cancel, Action::Interrupt]
        );
    }
}
