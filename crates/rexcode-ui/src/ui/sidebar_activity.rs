//! Groups the sidebar chats by activity: idle chats first, a few at a time,
//! then the working ones on a shelf that starts folded.
//!
//! It only arranges the chats that passed the archive and title filters. The
//! selected chat stays listed while its group is folded or cut short.

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::theme::tone;
use super::{App, chat_row, set};
use crate::present::{ChatItem, WORKING};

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
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Chat(ConversationId),
    More,
    Working,
}

fn row_key(row: &Row) -> RowKey {
    match row {
        Row::Chat(chat) => RowKey::Chat(chat.id),
        Row::More { .. } => RowKey::More,
        Row::Working { .. } => RowKey::Working,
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
    cx.effect(move |runtime| {
        let searching = query.with(runtime, |query| !query.trim().is_empty());
        let expanded = expanded.get(runtime);
        let open = open.get(runtime);
        let arranged = shown.with(runtime, |chats| arrange(chats, searching, expanded, open));
        set(runtime, rows, arranged);
    });

    variable_list(rows, row_key, 52.0, move |cx, row: Signal<Row>| {
        match row.with_untracked(cx, Clone::clone) {
            Row::Chat(first) => {
                // The key keeps this row a chat for as long as it is mounted.
                let item = cx.signal(first);
                cx.effect(move |runtime| {
                    if let Row::Chat(chat) = row.with(runtime, Clone::clone) {
                        set(runtime, item, chat);
                    }
                });
                chat_row(app.clone(), item).boxed()
            }
            Row::More { .. } => fold_button(app.clone(), row, expanded).boxed(),
            Row::Working { .. } => fold_button(app.clone(), row, open).boxed(),
        }
    })
    .flex_1()
    .min_h(0.0)
}

/// A full-width row that flips `fold`.
fn fold_button(app: App, row: Signal<Row>, fold: Signal<bool>) -> impl View {
    let scheme = app.ui.scheme;
    vstack(
        button(bind(move |rt| row.with(rt, label)))
            .justify_start()
            .text_size(12.0)
            .bg(tone(scheme, |p| p.sidebar))
            .text_color(tone(scheme, |p| p.muted))
            .on_click(move |cx, _| fold.update(cx, |fold| *fold = !*fold)),
    )
    .items_stretch()
    .pb(4.0)
}

fn label(row: &Row) -> String {
    match row {
        Row::Chat(_) => String::new(),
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
    fn a_search_lists_every_match() {
        let chats: Vec<_> = (1..=8).map(|n| chat(n, n == 1, false)).collect();
        assert_eq!(
            names(&arrange(&chats, true, false, false)),
            ["8", "7", "6", "5", "4", "3", "2", "1"]
        );
    }
}
