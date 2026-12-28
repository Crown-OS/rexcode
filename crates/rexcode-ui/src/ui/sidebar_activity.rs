//! Groups the sidebar chats by activity: idle chats first, a few at a time,
//! then the working ones on a shelf that starts folded. With Activity off, a
//! compact list groups them by project instead.
//!
//! It only arranges the chats that passed the archive and title filters. The
//! selected chat stays listed while its group is folded or cut short.
//!
//! Ctrl+1 to Ctrl+9 open the first nine chats as they are listed here, and
//! holding Ctrl shows which is which.

mod grouped;

use crownui::ext::{Key, Kind, Modifiers, NamedKey};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::theme::tone;
use super::theme::typography::sized;
use super::{App, chat_row, set, sidebar_empty};
use crate::present::{ChatItem, WORKING, binding_label};

/// The [`binding_label`] of a chat. `None` if the chat cannot be read now.
pub(super) fn agent_of(app: &App, id: ConversationId) -> Option<String> {
    let controller = app.controller.try_borrow().ok()?;
    let conversation = controller.as_ref()?.model().conversation(id)?;
    Some(binding_label(conversation))
}

/// A chat's row with the agent it is bound to underneath.
fn bound_row(cx: &mut Cx, app: App, item: Signal<ChatItem>) -> impl View + use<> {
    let agent = cx.signal(String::new());
    let scheme = app.ui.scheme;
    let source = app.clone();
    cx.effect(move |runtime| {
        // A replay that brings a binding also changes the listed title.
        source.ui.chats.with(runtime, |_| ());
        let id = item.with(runtime, |chat| chat.id);
        if let Some(found) = agent_of(&source, id) {
            set(runtime, agent, found);
        }
    });
    vstack((
        chat_row(app, item),
        text(bind(move |rt| agent.with(rt, String::clone)))
            .truncate()
            .min_w(0.0)
            .px(10.0)
            .pb(4.0)
            .text_size(sized(11.0))
            .text_color(tone(scheme, |p| p.muted)),
    ))
    .items_stretch()
}

/// Idle chats listed before "Show more".
const PAGE: usize = 5;

/// One row of the sidebar list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Chat(ChatItem),
    /// Pages the idle chats. `hidden` counts those left out while collapsed.
    More {
        hidden: usize,
        expanded: bool,
    },
    /// The title of the working shelf.
    Working {
        count: usize,
        open: bool,
    },
    /// The fold of empty projects, or one of them.
    Empty(sidebar_empty::Entry),
    /// The name of a group in the compact list. `None` is for no project.
    Heading {
        project: Option<u64>,
        name: String,
    },
    /// A chat in the compact list, without its agent.
    Compact(ChatItem),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Chat(ConversationId),
    More,
    Working,
    EmptyFold,
    EmptyProject(u64),
    Heading(Option<u64>),
    /// Apart from `Chat`, so that switching lists builds the row anew.
    Compact(ConversationId),
}

fn row_key(row: &Row) -> RowKey {
    match row {
        Row::Chat(chat) => RowKey::Chat(chat.id),
        Row::More { .. } => RowKey::More,
        Row::Working { .. } => RowKey::Working,
        Row::Empty(sidebar_empty::Entry::Fold { .. }) => RowKey::EmptyFold,
        Row::Empty(sidebar_empty::Entry::Project(p)) => RowKey::EmptyProject(p.id),
        Row::Heading { project, .. } => RowKey::Heading(*project),
        Row::Compact(chat) => RowKey::Compact(chat.id),
    }
}

/// Arranges `chats`, given oldest first, with the newest first in each group.
/// A search lists every match, so that none hides behind a fold.
fn arrange(chats: &[ChatItem], searching: bool, expanded: bool, open: bool) -> Vec<Row> {
    let (working, idle): (Vec<&ChatItem>, Vec<&ChatItem>) =
        chats.iter().rev().partition(|chat| chat.status == WORKING);
    let hidden = if searching {
        0
    } else {
        idle.iter().skip(PAGE).filter(|chat| !chat.selected).count()
    };

    let mut rows = Vec::with_capacity(chats.len() + 2);
    rows.extend(
        idle.into_iter()
            .enumerate()
            .filter(|(at, chat)| searching || expanded || *at < PAGE || chat.selected)
            .map(|(_, chat)| Row::Chat(chat.clone())),
    );
    if hidden > 0 {
        rows.push(Row::More { hidden, expanded });
    }
    if !working.is_empty() {
        if !searching {
            rows.push(Row::Working {
                count: working.len(),
                open,
            });
        }
        rows.extend(
            working
                .into_iter()
                .filter(|chat| searching || open || chat.selected)
                .map(|chat| Row::Chat(chat.clone())),
        );
    }
    rows
}

/// How many chats have a jump.
const JUMPS: usize = 9;

/// The chats that Ctrl+digit opens, and whether their keys are showing.
#[derive(Clone, Copy)]
pub(super) struct Jumps {
    /// In list order. A chat that a fold leaves out has no jump.
    order: Signal<Vec<ConversationId>>,
    held: Signal<bool>,
}

impl Jumps {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            order: cx.signal(Vec::new()),
            held: cx.signal(false),
        }
    }

    /// The keys that open `id`, while Ctrl is held.
    pub(super) fn hint(self, runtime: &mut Runtime, id: ConversationId) -> Option<String> {
        if !self.held.get(runtime) {
            return None;
        }
        self.order.with(runtime, |order| {
            let at = order.iter().position(|chat| *chat == id)?;
            Some(format!("Ctrl+{}", at + 1))
        })
    }

    /// Hides the keys, for when the release of Ctrl may not reach the window.
    pub(super) fn release(self, cx: &mut Cx) {
        set(cx, self.held, false);
    }
}

/// What a key press means for the jumps.
#[derive(Debug, PartialEq, Eq)]
enum Press {
    /// Opens the chat at this place in the list.
    Jump(usize),
    /// Shows or hides the keys.
    Hold(bool),
}

fn pressed(key: Key, modifiers: Modifiers) -> Press {
    let control = Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    };
    match key {
        // The press of Ctrl itself may or may not report it as held.
        Key::Named(NamedKey::Control) => {
            Press::Hold(modifiers == control || modifiers == Modifiers::NONE)
        }
        Key::Character(digit @ '1'..='9') if modifiers == control => {
            Press::Jump(digit as usize - '1' as usize)
        }
        _ => Press::Hold(false),
    }
}

/// Takes the jump keys from `shell`, the root of the window, which keys reach
/// wherever the focus is, but not from inside a dialog.
pub(super) fn listen<K: Kind>(app: App, shell: Element<K>) -> Element<K> {
    let jumps = app.ui.jumps;
    shell
        .on_key_down(move |cx, event| match pressed(event.key, event.modifiers) {
            Press::Jump(at) => {
                event.prevent_default();
                let id = jumps
                    .order
                    .with_untracked(cx, |order| order.get(at).copied());
                if let Some(id) = id.filter(|_| !event.repeat) {
                    app.act(cx, |controller| controller.open(id));
                }
            }
            Press::Hold(held) => set(cx, jumps.held, held),
        })
        .on_key_up(move |cx, event| {
            if event.key == Key::Named(NamedKey::Control) || !event.modifiers.ctrl_key {
                jumps.release(cx);
            }
        })
        .on_pointer_down(move |cx, _| jumps.release(cx))
}

/// The chats of the first rows, in the order listed.
fn targets(rows: &[Row]) -> Vec<ConversationId> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Chat(chat) | Row::Compact(chat) => Some(chat.id),
            _ => None,
        })
        .take(JUMPS)
        .collect()
}

/// The list of the `shown` chats. Its folds last as long as the sidebar.
pub(super) fn list(
    cx: &mut Cx,
    app: App,
    shown: Signal<Vec<ChatItem>>,
    query: Signal<String>,
) -> impl View + use<> {
    let expanded = cx.signal(false);
    let open = cx.signal(false);
    let rows = cx.signal(Vec::new());
    let jumps = app.ui.jumps;
    let folds = app.ui.folds;
    let empty = folds.rows(cx, &app);
    let (compact, loaded) = grouped::choice(cx, &app);
    let groups = grouped::follow(cx, &app, compact);
    let toggle = grouped::toggle(app.clone(), compact, loaded);
    cx.effect(move |runtime| {
        let searching = query.with(runtime, |query| !query.trim().is_empty());
        let mut arranged = if compact.get(runtime) {
            runtime.with2(shown, groups, |chats, groups| {
                grouped::arrange(chats, groups)
            })
        } else {
            let expanded = expanded.get(runtime);
            let open = open.get(runtime);
            shown.with(runtime, |chats| arrange(chats, searching, expanded, open))
        };
        // A search is for chats, so it leaves the projects out.
        if !searching {
            empty.with(runtime, |empty| {
                arranged.extend(empty.iter().cloned().map(Row::Empty));
            });
        }
        set(runtime, jumps.order, targets(&arranged));
        set(runtime, rows, arranged);
    });

    let scheme = app.ui.scheme;
    let chats = variable_list(rows, row_key, 70.0, move |cx, row: Signal<Row>| {
        match row.with_untracked(cx, Clone::clone) {
            Row::Chat(first) => {
                // The key keeps this row a chat for as long as it is mounted.
                let item = cx.signal(first);
                cx.effect(move |runtime| {
                    if let Row::Chat(chat) = row.with(runtime, Clone::clone) {
                        set(runtime, item, chat);
                    }
                });
                bound_row(cx, app.clone(), item).boxed()
            }
            Row::More { .. } => fold_button(app.clone(), row, expanded).boxed(),
            Row::Working { .. } => fold_button(app.clone(), row, open).boxed(),
            Row::Empty(first) => {
                let entry = cx.signal(first);
                cx.effect(move |runtime| {
                    if let Row::Empty(found) = row.with(runtime, Clone::clone) {
                        set(runtime, entry, found);
                    }
                });
                sidebar_empty::row(app.clone(), folds, entry).boxed()
            }
            Row::Heading { .. } => text(bind(move |rt| row.with(rt, label)))
                .role(Role::Heading)
                .truncate()
                .min_w(0.0)
                .px(4.0)
                .pb(4.0)
                .text_size(sized(12.0))
                .text_color(tone(scheme, |p| p.muted))
                .boxed(),
            Row::Compact(first) => {
                let item = cx.signal(first);
                cx.effect(move |runtime| {
                    if let Row::Compact(chat) = row.with(runtime, Clone::clone) {
                        set(runtime, item, chat);
                    }
                });
                chat_row(app.clone(), item).boxed()
            }
        }
    })
    .flex_1()
    .min_h(0.0);
    vstack((toggle, chats))
        .items_stretch()
        .gap(4.0)
        .flex_1()
        .min_h(0.0)
}

/// A full-width row that flips `fold`.
fn fold_button(app: App, row: Signal<Row>, fold: Signal<bool>) -> impl View {
    let scheme = app.ui.scheme;
    vstack(
        button(bind(move |rt| row.with(rt, label)))
            .justify_start()
            .text_size(sized(12.0))
            .bg(tone(scheme, |p| p.sidebar))
            .text_color(tone(scheme, |p| p.muted))
            .on_click(move |cx, _| fold.update(cx, |fold| *fold = !*fold)),
    )
    .items_stretch()
    .pb(4.0)
}

fn label(row: &Row) -> String {
    match row {
        Row::Chat(_) | Row::Compact(_) | Row::Empty(_) => String::new(),
        Row::Heading { name, .. } => name.clone(),
        Row::More { expanded: true, .. } => "Show less".into(),
        Row::More { hidden, .. } => format!("Show {hidden} more"),
        Row::Working { count, open } => {
            format!("{} Working {count}", if *open { "▾" } else { "▸" })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn chat(n: u128, working: bool, selected: bool) -> ChatItem {
        ChatItem {
            id: ConversationId::new(NonZeroU128::MIN.saturating_add(n)),
            title: n.to_string(),
            status: if working { WORKING } else { "" },
            selected,
        }
    }

    /// Chat titles and fold labels, in list order.
    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Chat(chat) => chat.title.clone(),
                fold => label(fold),
            })
            .collect()
    }

    #[test]
    fn a_long_idle_group_is_cut_short_around_the_selection() {
        let mut chats: Vec<_> = (1..=8).map(|n| chat(n, false, false)).collect();
        assert_eq!(
            names(&arrange(&chats, false, false, false)),
            ["8", "7", "6", "5", "4", "Show 3 more"]
        );
        chats[1].selected = true;
        assert_eq!(
            names(&arrange(&chats, false, false, false)),
            ["8", "7", "6", "5", "4", "2", "Show 2 more"]
        );
        assert_eq!(
            names(&arrange(&chats, false, true, false)),
            ["8", "7", "6", "5", "4", "3", "2", "1", "Show less"]
        );
    }

    #[test]
    fn no_pager_when_nothing_would_be_hidden() {
        let mut chats: Vec<_> = (1..=6).map(|n| chat(n, false, false)).collect();
        chats[0].selected = true;
        assert_eq!(arrange(&chats, false, false, false).len(), 6);
        assert_eq!(arrange(&chats[1..], false, true, false).len(), 5);
        assert!(arrange(&[], false, false, false).is_empty());
    }

    #[test]
    fn working_chats_fold_but_keep_the_selected_one() {
        let chats = [
            chat(1, true, true),
            chat(2, false, false),
            chat(3, true, false),
        ];
        assert_eq!(
            names(&arrange(&chats, false, false, false)),
            ["2", "▸ Working 2", "1"]
        );
        assert_eq!(
            names(&arrange(&chats, false, false, true)),
            ["2", "▾ Working 2", "3", "1"]
        );
    }

    #[test]
    fn jumps_follow_the_list_past_folds_and_stop_at_nine() {
        let chats: Vec<_> = (1..=12).map(|n| chat(n, n == 12, false)).collect();
        let ids = |numbers: &[u128]| -> Vec<_> {
            numbers.iter().map(|n| chat(*n, false, false).id).collect()
        };
        assert_eq!(
            targets(&arrange(&chats, false, false, false)),
            ids(&[11, 10, 9, 8, 7])
        );
        assert_eq!(
            targets(&arrange(&chats, false, true, true)),
            ids(&[11, 10, 9, 8, 7, 6, 5, 4, 3])
        );
    }

    #[test]
    fn only_ctrl_alone_shows_the_keys_and_takes_digits() {
        let control = Modifiers {
            ctrl_key: true,
            ..Modifiers::NONE
        };
        let shifted = Modifiers {
            shift_key: true,
            ..control
        };
        let ctrl = Key::Named(NamedKey::Control);
        assert_eq!(pressed(ctrl, Modifiers::NONE), Press::Hold(true));
        assert_eq!(pressed(ctrl, control), Press::Hold(true));
        assert_eq!(pressed(ctrl, shifted), Press::Hold(false));
        assert_eq!(pressed(Key::Character('1'), control), Press::Jump(0));
        assert_eq!(pressed(Key::Character('9'), control), Press::Jump(8));
        for (key, modifiers) in [
            ('0', control),
            ('1', shifted),
            ('1', Modifiers::NONE),
            ('k', control),
        ] {
            assert_eq!(pressed(Key::Character(key), modifiers), Press::Hold(false));
        }
    }

    #[test]
    fn a_search_lists_every_match() {
        let chats: Vec<_> = (1..=8).map(|n| chat(n, n == 1, false)).collect();
        assert_eq!(
            names(&arrange(&chats, true, false, false)),
            ["8", "7", "6", "5", "4", "3", "2", "1"]
        );
    }
}
