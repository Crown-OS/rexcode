//! A short task checklist the user keeps for each chat.
//!
//! It is local to this desktop: nothing is sent to the daemon or added to the
//! transcript. Lists are kept in a private file beside the chat list. Every
//! change is applied to what is stored at that moment, under the file lock, so
//! that windows do not overwrite each other's tasks.

use std::collections::BTreeMap;

use anyhow::Context;
use crownui::ext::{Key, NamedKey};
use crownui::kit::progress;
use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use super::super::markdown::mounted;
use super::super::theme::{Look, tone};
use super::super::{App, accented, set};
use crate::Controller;
use crate::index::Index;

const EXTENSION: &str = "checklist";
/// The most tasks one chat has.
const MAX_ITEMS: usize = 50;
/// The most characters one task has. Longer text is cut.
const MAX_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Item {
    id: u64,
    title: String,
    #[serde(default)]
    done: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    /// Ids are never used twice, so a stale window cannot change the wrong task.
    #[serde(default)]
    next: u64,
    #[serde(default)]
    chats: BTreeMap<ConversationId, Vec<Item>>,
}

#[derive(Debug)]
enum Change {
    Add(String),
    Rename(u64, String),
    /// Sets rather than flips, so that the result is what was clicked.
    Done(u64, bool),
    Delete(u64),
}

fn clean(title: &str) -> Option<String> {
    let title: String = title.trim().chars().take(MAX_CHARS).collect();
    (!title.is_empty()).then_some(title)
}

impl Stored {
    fn items(&self, chat: ConversationId) -> Vec<Item> {
        self.chats.get(&chat).cloned().unwrap_or_default()
    }

    fn apply(&mut self, chat: ConversationId, change: &Change) {
        let items = self.chats.entry(chat).or_default();
        match change {
            Change::Add(title) => {
                if items.len() < MAX_ITEMS
                    && let Some(title) = clean(title)
                {
                    self.next = self.next.saturating_add(1);
                    items.push(Item {
                        id: self.next,
                        title,
                        done: false,
                    });
                }
            }
            Change::Rename(id, title) => {
                if let Some(item) = items.iter_mut().find(|item| item.id == *id)
                    && let Some(title) = clean(title)
                {
                    item.title = title;
                }
            }
            Change::Done(id, done) => {
                if let Some(item) = items.iter_mut().find(|item| item.id == *id) {
                    item.done = *done;
                }
            }
            Change::Delete(id) => items.retain(|item| item.id != *id),
        }
        if items.is_empty() {
            self.chats.remove(&chat);
        }
    }
}

fn load(index: &Index, chat: ConversationId) -> anyhow::Result<Vec<Item>> {
    Ok(index.load_sidecar::<Stored>(EXTENSION)?.items(chat))
}

/// Applies `change` to the stored lists and returns the list of `chat`.
fn save(index: &Index, chat: ConversationId, change: &Change) -> anyhow::Result<Vec<Item>> {
    let mut items = Vec::new();
    index.update_private_sidecar(EXTENSION, |stored: &mut Stored| {
        stored.apply(chat, change);
        items = stored.items(chat);
    })?;
    Ok(items)
}

fn done(items: &[Item]) -> usize {
    items.iter().filter(|item| item.done).count()
}

fn summary(items: &[Item]) -> String {
    if items.is_empty() {
        "Tasks".to_owned()
    } else {
        format!("Tasks · {}/{} done", done(items), items.len())
    }
}

/// The list of one shown chat.
#[derive(Clone, Copy)]
struct Checklist {
    chat: ConversationId,
    /// `None` if this desktop has nowhere to keep it.
    index: Store<Option<Index>>,
    scheme: Signal<Look>,
    items: Signal<Vec<Item>>,
    error: Signal<Option<String>>,
    /// The task being edited, and its new text.
    editing: Signal<Option<u64>>,
    edit: Signal<String>,
}

impl Checklist {
    /// Saves `change`. On failure the list stays as it was, and says why.
    fn change(self, cx: &mut Cx, change: Change) -> bool {
        let saved = self.index.with(cx, |index| {
            let index = index.as_ref().context("there is no place to keep them")?;
            save(index, self.chat, &change)
        });
        match saved {
            Ok(items) => {
                set(cx, self.items, items);
                set(cx, self.error, None);
                true
            }
            Err(error) => {
                let message = format!("Tasks were not saved: {error:#}");
                set(cx, self.error, Some(message));
                false
            }
        }
    }

    fn finish_edit(self, cx: &mut Cx) {
        let Some(id) = self.editing.get(cx) else {
            return;
        };
        let title = self.edit.get(cx);
        // Emptied text keeps the old title; Delete is how a task goes away.
        if clean(&title).is_none() || self.change(cx, Change::Rename(id, title)) {
            self.editing.set(cx, None);
        }
    }

    fn row(self, item: Signal<Item>, id: u64) -> impl View {
        keyed(
            move |rt| self.editing.get(rt) == Some(id),
            move |_, editing| {
                if editing {
                    self.editor().boxed()
                } else {
                    self.shown(item, id).boxed()
                }
            },
        )
    }

    fn shown(self, item: Signal<Item>, id: u64) -> impl View {
        let named = move |verb: &'static str| {
            bind(move |rt: &mut Runtime| item.with(rt, |item| format!("{verb} {}", item.title)))
        };
        let check = button(bind(move |rt| {
            if item.with(rt, |item| item.done) {
                "✓".to_owned()
            } else {
                "○".to_owned()
            }
        }))
        .label(named("Done:"))
        .role(Role::Checkbox)
        .shrink(0.0)
        .bg(tone(self.scheme, |p| p.raised))
        .on_click(move |cx, _| {
            let done = item.with_untracked(cx, |item| item.done);
            self.change(cx, Change::Done(id, !done));
        });
        hstack((
            mounted(check, move |cx, node| {
                cx.bind_checked(node, move |rt| item.with(rt, |item| item.done));
            }),
            text(bind(move |rt| item.with(rt, |item| item.title.clone())))
                .flex_1()
                .min_w(0.0),
            button("Edit")
                .label(named("Edit task"))
                .text_size(11.0)
                .shrink(0.0)
                .on_click(move |cx, _| {
                    let title = item.with_untracked(cx, |item| item.title.clone());
                    self.edit.set(cx, title);
                    self.editing.set(cx, Some(id));
                }),
            button("Delete")
                .label(named("Delete task"))
                .text_size(11.0)
                .shrink(0.0)
                .on_click(move |cx, _| {
                    self.change(cx, Change::Delete(id));
                }),
        ))
        .items_center()
        .gap(6.0)
    }

    fn editor(self) -> impl View {
        let field = text_field(self.edit, "Task")
            .label("Edit task text")
            .flex_1()
            .min_w(0.0)
            .on_submit(move |cx, _| self.finish_edit(cx))
            .on_key_down(move |cx, event| {
                if event.key == Key::Named(NamedKey::Escape) {
                    event.prevent_default();
                    self.editing.set(cx, None);
                }
            });
        hstack((
            mounted(field, |cx, node| cx.request_focus(node))
                .flex_1()
                .min_w(0.0),
            button("Save").on_click(move |cx, _| self.finish_edit(cx)),
            button("Cancel").on_click(move |cx, _| self.editing.set(cx, None)),
        ))
        .items_center()
        .gap(6.0)
    }

    fn body(self, draft: Signal<String>) -> impl View {
        let full = move |rt: &mut Runtime| self.items.with(rt, |items| items.len() >= MAX_ITEMS);
        let add = move |cx: &mut Cx| {
            let title = draft.get(cx);
            // Typed text is kept if it cannot be added.
            if clean(&title).is_some()
                && !self.items.with_untracked(cx, |i| i.len() >= MAX_ITEMS)
                && self.change(cx, Change::Add(title))
            {
                draft.set(cx, String::new());
            }
        };
        vstack((
            progress(bind(move |rt| {
                self.items
                    .with(rt, |items| done(items) as f32 / items.len().max(1) as f32)
            }))
            .label("Task progress"),
            scroll_view(
                for_each(
                    self.items,
                    |item| item.id,
                    move |cx, item| {
                        let id = item.with_untracked(cx, |item| item.id);
                        self.row(item, id)
                    },
                )
                .flex_col()
                .items_stretch()
                .gap(4.0),
            )
            .max_h(160.0)
            .min_h(0.0),
            hstack((
                text_field(draft, "Add a task")
                    .label("New task")
                    .flex_1()
                    .min_w(0.0)
                    .on_submit(move |cx, _| add(cx)),
                accented(button("Add task"), self.scheme)
                    .disabled(bind(move |rt| {
                        full(rt) || draft.with(rt, |title| title.trim().is_empty())
                    }))
                    .on_click(move |cx, _| add(cx)),
            ))
            .items_center()
            .gap(6.0),
        ))
        .items_stretch()
        .gap(6.0)
    }
}

/// The checklist of `chat`, folded to its progress until opened.
pub(super) fn view(cx: &mut Cx, app: &App, chat: ConversationId) -> impl View + use<> {
    let index = app
        .controller
        .borrow()
        .as_ref()
        .and_then(Controller::index)
        .cloned();
    // A file which cannot be read is reported, and never overwritten.
    let (items, error) = match index.as_ref().map(|index| load(index, chat)) {
        Some(Ok(items)) => (items, None),
        Some(Err(error)) => (Vec::new(), Some(format!("Cannot read tasks: {error:#}"))),
        None => (Vec::new(), None),
    };
    let list = Checklist {
        chat,
        index: cx.store(index),
        scheme: app.ui.scheme,
        items: cx.signal(items),
        error: cx.signal(error),
        editing: cx.signal(None),
        edit: cx.signal(String::new()),
    };
    let open = cx.signal(false);
    let draft = cx.signal(String::new());

    vstack((
        button(bind(move |rt| list.items.with(rt, |items| summary(items))))
            .label(bind(move |rt| list.items.with(rt, |items| summary(items))))
            .self_start()
            .text_size(12.0)
            .bg(tone(list.scheme, |p| p.raised))
            .on_click(move |cx, _| open.update(cx, |open| *open = !*open)),
        keyed(
            move |rt| open.get(rt),
            move |_, open| {
                if open {
                    list.body(draft).boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            },
        ),
        show(
            bind(move |rt| list.error.with(rt, Option::is_some)),
            move || {
                text(bind(move |rt| {
                    list.error
                        .with(rt, |error| error.clone().unwrap_or_default())
                }))
                .p(8.0)
                .rounded(8.0)
                .bg(tone(list.scheme, |p| p.warning))
                .text_color(tone(list.scheme, |p| p.on_warning))
            },
            || vstack(()).display_none(),
        ),
    ))
    .items_stretch()
    .gap(6.0)
    .px(20.0)
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn chat(n: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(n))
    }

    fn titles(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.title.as_str()).collect()
    }

    #[test]
    fn changes_persist_per_chat_and_merge_with_other_writers() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let other_window = index.clone();

        let first = save(&index, chat(1), &Change::Add("  write  ".into()))?[0].id;
        save(&other_window, chat(1), &Change::Add("test".into()))?;
        save(&index, chat(2), &Change::Add("elsewhere".into()))?;
        save(&index, chat(1), &Change::Done(first, true))?;
        let items = save(&index, chat(1), &Change::Rename(first, "rewrite".into()))?;

        assert_eq!(titles(&items), ["rewrite", "test"]);
        assert_eq!(summary(&items), "Tasks · 1/2 done");
        assert_eq!(load(&index, chat(1))?, items);
        assert_eq!(titles(&load(&index, chat(2))?), ["elsewhere"]);
        let mode = std::fs::metadata(directory.path().join("list.checklist"))?
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn deleted_ids_are_not_reused_and_empty_lists_are_dropped() {
        let mut stored = Stored::default();
        stored.apply(chat(1), &Change::Add("one".into()));
        let old = stored.items(chat(1))[0].id;
        stored.apply(chat(1), &Change::Delete(old));
        assert!(stored.chats.is_empty());
        stored.apply(chat(1), &Change::Add("two".into()));
        // A window still showing "one" changes nothing.
        stored.apply(chat(1), &Change::Done(old, true));
        assert!(!stored.items(chat(1))[0].done);
    }

    #[test]
    fn text_and_count_are_bounded() {
        let mut stored = Stored::default();
        stored.apply(chat(1), &Change::Add("   ".into()));
        assert!(stored.chats.is_empty());
        for _ in 0..=MAX_ITEMS {
            stored.apply(chat(1), &Change::Add("é".repeat(MAX_CHARS + 1)));
        }
        let items = stored.items(chat(1));
        assert_eq!(items.len(), MAX_ITEMS);
        assert_eq!(items[0].title.chars().count(), MAX_CHARS);
        stored.apply(chat(1), &Change::Rename(items[0].id, " ".into()));
        assert_eq!(stored.items(chat(1))[0], items[0]);
    }

    #[test]
    fn a_damaged_file_is_not_overwritten() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let index = Index::new(directory.path().join("list.json"));
        let path = directory.path().join("list.checklist");
        std::fs::write(&path, "not json")?;
        assert!(load(&index, chat(1)).is_err());
        assert!(save(&index, chat(1), &Change::Add("one".into())).is_err());
        assert_eq!(std::fs::read_to_string(path)?, "not json");
        Ok(())
    }
}
