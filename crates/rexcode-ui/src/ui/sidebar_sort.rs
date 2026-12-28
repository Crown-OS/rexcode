//! The order of the sidebar chats, and the saved choice of it.
//!
//! The order applies within each activity group, so working chats stay on their
//! shelf whichever is chosen. The choice is kept beside the chat list.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use super::ages::Age;
use super::theme::tone;
use super::{App, set};
use crate::Controller;
use crate::index::Index;
use crate::present::ChatItem;

/// The sidecar of the chat list that keeps [`Defaults`].
const EXTENSION: &str = "sidebar";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Sort {
    /// Last watched change first. Chats with no known time come after.
    Updated,
    /// Newest chat first.
    #[default]
    Created,
    /// By title, ignoring case.
    Name,
}

/// What the sidebar opens with.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Defaults {
    sort: Sort,
}

/// The saved order. A file that cannot be read means the default one.
pub(super) fn load(controller: &Controller) -> Sort {
    controller.index().map(read).unwrap_or_default()
}

fn read(index: &Index) -> Sort {
    match index.load_sidecar::<Defaults>(EXTENSION) {
        Ok(defaults) => defaults.sort,
        Err(error) => {
            eprintln!("cannot load the sidebar defaults: {error:#}");
            Sort::default()
        }
    }
}

/// Keeps `sort` for the next launch. A damaged file is left as it is.
fn save(index: &Index, sort: Sort) -> anyhow::Result<()> {
    index.update_sidecar(EXTENSION, |defaults: &mut Defaults| defaults.sort = sort)
}

/// Orders `chats`, given oldest first, so that the last is the one to list
/// first. Ties leave the newer chat ahead.
fn order(chats: &mut [ChatItem], sort: Sort, ages: &BTreeMap<ConversationId, Age>) {
    match sort {
        Sort::Created => {}
        Sort::Updated => chats.sort_by_key(|chat| Reverse(rank(ages.get(&chat.id)))),
        Sort::Name => chats.sort_by_cached_key(|chat| Reverse(chat.title.to_lowercase())),
    }
}

/// Smaller is more recent.
fn rank(age: Option<&Age>) -> (u8, u64) {
    match age {
        Some(Age::Now) => (0, 0),
        Some(Age::Minutes(n)) => (1, *n),
        Some(Age::Hours(n)) => (2, *n),
        Some(Age::Days(n)) => (3, *n),
        Some(Age::Weeks(n)) => (4, *n),
        None => (5, 0),
    }
}

/// The `shown` chats in the chosen order, as the activity list takes them.
pub(super) fn sorted(
    cx: &mut Cx,
    app: &App,
    shown: Signal<Vec<ChatItem>>,
) -> Signal<Vec<ChatItem>> {
    let ui = app.ui;
    let sorted = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let sort = ui.sort.get(runtime);
        let mut chats = shown.with(runtime, Clone::clone);
        if sort == Sort::Updated {
            ui.ages.with(runtime, |ages| order(&mut chats, sort, ages));
        } else if sort == Sort::Name {
            order(&mut chats, sort, &BTreeMap::new());
        }
        set(runtime, sorted, chats);
    });
    sorted
}

/// A button for each order. Choosing one saves it.
pub(super) fn controls(app: &App) -> impl View + use<> {
    let choice = |sort: Sort, title: &'static str, by: &'static str| {
        let app = app.clone();
        let ui = app.ui;
        button(title)
            // Say which is chosen, not only show it.
            .label(bind(move |rt| {
                let verb = if ui.sort.get(rt) == sort {
                    "Sorted"
                } else {
                    "Sort"
                };
                format!("{verb} by {by}")
            }))
            .text_size(11.0)
            .flex_1()
            .bg(bind(move |rt| {
                let palette = super::theme::palette(ui.scheme.get(rt));
                if ui.sort.get(rt) == sort {
                    palette.raised
                } else {
                    palette.sidebar
                }
            }))
            .text_color(tone(ui.scheme, |p| p.text))
            .on_click(move |cx, _| {
                ui.sort.set(cx, sort);
                let controller = app.controller.borrow();
                if let Some(index) = controller.as_ref().and_then(Controller::index)
                    && let Err(error) = save(index, sort)
                {
                    eprintln!("cannot save the sidebar defaults: {error:#}");
                }
            })
    };
    hstack((
        choice(Sort::Updated, "Recent", "recent activity"),
        choice(Sort::Created, "Newest", "creation"),
        choice(Sort::Name, "Name", "name"),
    ))
    .gap(4.0)
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn id(n: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(n))
    }

    /// The titles in list order, for chats created in the order of `titles`.
    fn listed(titles: &[&str], sort: Sort, ages: &[(u128, Age)]) -> Vec<String> {
        let mut chats: Vec<_> = (0..)
            .zip(titles)
            .map(|(n, title)| ChatItem {
                id: id(n),
                title: (*title).to_owned(),
                status: "",
                selected: false,
            })
            .collect();
        let ages = ages.iter().map(|(n, age)| (id(*n), *age)).collect();
        order(&mut chats, sort, &ages);
        chats.into_iter().rev().map(|chat| chat.title).collect()
    }

    #[test]
    fn each_order_lists_its_own_first() {
        let titles = ["beta", "Alpha", "gamma", "delta"];
        let ages = [
            (0, Age::Minutes(2)),
            (1, Age::Hours(1)),
            (2, Age::Minutes(9)),
        ];
        assert_eq!(
            listed(&titles, Sort::Created, &ages),
            ["delta", "gamma", "Alpha", "beta"]
        );
        // The chat with no known time comes last.
        assert_eq!(
            listed(&titles, Sort::Updated, &ages),
            ["beta", "gamma", "Alpha", "delta"]
        );
        assert_eq!(
            listed(&titles, Sort::Name, &ages),
            ["Alpha", "beta", "delta", "gamma"]
        );
    }

    #[test]
    fn ties_list_the_newer_chat_first() {
        assert_eq!(listed(&["a", "b"], Sort::Updated, &[]), ["b", "a"]);
        assert_eq!(listed(&["same", "Same"], Sort::Name, &[]), ["Same", "same"]);
    }

    #[test]
    fn the_choice_is_saved_and_a_damaged_file_is_kept() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        assert_eq!(read(&index), Sort::Created);
        save(&index, Sort::Name)?;
        assert_eq!(read(&index), Sort::Name);

        let file = directory.path().join("list.sidebar");
        std::fs::write(&file, "not json")?;
        assert_eq!(read(&index), Sort::Created);
        assert!(save(&index, Sort::Created).is_err());
        assert_eq!(std::fs::read_to_string(&file)?, "not json");
        Ok(())
    }
}
