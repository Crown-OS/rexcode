//! Find in the transcript of the selected chat.
//!
//! The variable list mounts only the rows near the viewport and cannot scroll
//! to a row by index, so the heights its rows lay out to are recorded here to
//! work out where a match is, the same way the list places them.

use std::collections::HashMap;
use std::rc::Rc;

use crownui::ext::{Key, Keybind, Kind, Modifiers, NamedKey, NodeId};
use crownui::prelude::*;

use super::super::theme::{self, tone};
use crate::present::{Entry, EntryKey};

/// The height the transcript list assumes for a row it has not laid out.
use super::scroll::ROW_ESTIMATE as ESTIMATED_ROW;

/// One occurrence of the query.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Match {
    key: EntryKey,
    /// Which occurrence within its entry, so it stays current as text streams.
    ordinal: usize,
    /// How far into the entry's text it starts, from 0 to 1.
    fraction: f32,
}

impl Match {
    fn id(&self) -> (EntryKey, usize) {
        (self.key, self.ordinal)
    }
}

#[derive(PartialEq)]
struct Found {
    query: String,
    history: Rc<[Match]>,
    tail: Vec<Match>,
}

impl Found {
    fn position(&self, id: (EntryKey, usize)) -> Option<usize> {
        self.history
            .iter()
            .chain(&self.tail)
            .position(|found| found.id() == id)
    }

    fn len(&self) -> usize {
        self.history.len() + self.tail.len()
    }

    fn at(&self, index: usize) -> Match {
        self.history
            .get(index)
            .copied()
            .unwrap_or_else(|| self.tail[index - self.history.len()])
    }
}

/// Case-insensitive, non-overlapping occurrences in reading order.
fn search(entries: &[Entry], query: &str) -> Vec<Match> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for entry in entries {
        let text = entry.text.to_lowercase();
        let length = text.len() as f32;
        matches.extend(
            text.match_indices(&needle)
                .enumerate()
                .map(|(ordinal, (start, _))| Match {
                    key: entry.key,
                    ordinal,
                    fraction: start as f32 / length,
                }),
        );
    }
    matches
}

/// The next or previous index, wrapping around.
fn step(count: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match current {
        Some(index) if forward && index < last => index + 1,
        Some(index) if !forward && index > 0 => index.min(count) - 1,
        _ if forward => 0,
        _ => last,
    })
}

/// How far below the top of its row to scroll, to show a match in a row taller
/// than the viewport. An estimate: it takes text to be evenly spread.
fn within_row(height: f32, viewport: f32, fraction: f32) -> f32 {
    if height <= viewport {
        return 0.0;
    }
    (height * fraction - viewport / 3.0)
        .min(height - 1.0)
        .max(0.0)
}

fn row_top(entries: &[Entry], heights: &HashMap<EntryKey, f32>, position: usize) -> f32 {
    // Summed in list order, so that rounding agrees with the list.
    entries.iter().take(position).fold(0.0, |top, entry| {
        top + heights.get(&entry.key).copied().unwrap_or(ESTIMATED_ROW)
    })
}

/// The find state of one transcript.
#[derive(Clone, Copy)]
pub(super) struct Find {
    scheme: Signal<crate::ui::theme::Look>,
    entries: Signal<Vec<Entry>>,
    handle: ScrollHandle,
    follow: Store<bool>,
    open: Signal<bool>,
    query: Signal<String>,
    found: Memo<Found>,
    current: Signal<Option<(EntryKey, usize)>>,
    heights: Store<HashMap<EntryKey, f32>>,
    /// A match whose row had not been laid out when it was jumped to.
    pending: Store<Option<Match>>,
    field: Store<Option<NodeId>>,
}

impl Find {
    pub(super) fn new(
        cx: &mut Cx,
        scheme: Signal<crate::ui::theme::Look>,
        entries: Signal<Vec<Entry>>,
        history_version: Signal<u64>,
        handle: ScrollHandle,
        follow: Store<bool>,
    ) -> Self {
        let query = cx.signal(String::new());
        // Only the tail receives deltas. Keep the other results shared while
        // streaming, and stop tracking both signals for a closed search.
        let history = cx.memo(move |rt| -> Rc<[Match]> {
            let query = query.get(rt);
            if query.is_empty() {
                return Rc::default();
            }
            history_version.get(rt);
            entries.with_untracked(rt, |rows| {
                search(&rows[..rows.len().saturating_sub(1)], &query).into()
            })
        });
        let found = cx.memo(move |rt| {
            let query = query.get(rt);
            let history = history.get(rt);
            let tail = if query.is_empty() {
                Vec::new()
            } else {
                entries.with(rt, |rows| {
                    search(&rows[rows.len().saturating_sub(1)..], &query)
                })
            };
            Found {
                query,
                history,
                tail,
            }
        });
        let find = Self {
            scheme,
            entries,
            handle,
            follow,
            open: cx.signal(false),
            query,
            found,
            current: cx.signal(None),
            heights: cx.store(HashMap::new()),
            pending: cx.store(None),
            field: cx.store(None),
        };

        // A new query goes to its newest match. New text in the transcript
        // keeps the current match and does not scroll.
        let mut shown = String::new();
        cx.effect(move |rt| {
            let current = find.current.with_untracked(rt, |current| *current);
            let (target, new_query) = found.with(rt, |found| {
                let new_query = found.query != shown;
                if new_query {
                    shown.clone_from(&found.query);
                }
                let index = current
                    .filter(|_| !new_query)
                    .and_then(|id| found.position(id))
                    .or_else(|| found.len().checked_sub(1));
                (index.map(|index| found.at(index)), new_query)
            });
            let next = target.map(|target| target.id());
            if next != current {
                find.current.set(rt, next);
            }
            if new_query {
                find.pending.update(rt, |pending| *pending = None);
                if let Some(target) = target {
                    find.reveal(rt, target);
                }
            }
        });

        // Finish a jump once the list has laid out the row and resized.
        cx.effect(move |rt| {
            handle.content_size().with(rt, |_| ());
            let ready = find.pending.with(rt, |pending| {
                pending.filter(|target| {
                    find.heights
                        .with(rt, |heights| heights.contains_key(&target.key))
                })
            });
            if let Some(target) = ready {
                find.reveal(rt, target);
            }
        });
        find
    }

    fn reveal(self, rt: &mut Runtime, target: Match) {
        let viewport = self.handle.size().with_untracked(rt, |size| size.height);
        let place = self.entries.with_untracked(rt, |entries| {
            let position = entries.iter().position(|entry| entry.key == target.key)?;
            self.heights.with(rt, |heights| {
                let top = row_top(entries, heights, position);
                Some((top, heights.get(&target.key).copied()))
            })
        });
        let Some((top, height)) = place else {
            return;
        };
        // Streaming text must not pull the view away from the match.
        self.follow.update(rt, |follow| *follow = false);
        self.pending
            .update(rt, |pending| *pending = height.is_none().then_some(target));
        let inside = height.map_or(0.0, |height| within_row(height, viewport, target.fraction));
        self.handle
            .scroll_to_offset(rt, Vector::new(0.0, top + inside));
    }

    fn go(self, rt: &mut Runtime, forward: bool) {
        let current = self.current.with_untracked(rt, |current| *current);
        let target = self.found.with(rt, |found| {
            let index = current.and_then(|id| found.position(id));
            step(found.len(), index, forward).map(|index| found.at(index))
        });
        if let Some(target) = target {
            self.current.set(rt, Some(target.id()));
            self.reveal(rt, target);
        }
    }

    fn show(self, cx: &mut Cx) {
        if let Some(field) = self.field.with(cx, |field| *field) {
            cx.request_focus(field);
        } else {
            self.open.set(cx, true);
        }
    }

    fn close(self, cx: &mut Cx) {
        self.field.update(cx, |field| *field = None);
        self.query.set(cx, String::new());
        self.open.set(cx, false);
        // Resume following only if the view was left at the end.
        let at_end = super::at_end(cx, self.handle);
        self.follow.update(cx, |follow| *follow = at_end);
    }

    /// The user scrolled, so an unfinished jump must not move the view.
    pub(super) fn user_scrolled(self, rt: &mut Runtime) {
        self.pending.update(rt, |pending| *pending = None);
    }

    /// Whether the current match is in the entry with `key`.
    pub(super) fn is_current(self, rt: &mut Runtime, key: EntryKey) -> bool {
        self.current
            .with(rt, |current| current.is_some_and(|(found, _)| found == key))
    }

    /// Records the height a transcript row lays out to.
    pub(super) fn measured<V: View>(self, key: EntryKey, row: V) -> impl View {
        let heights = self.heights;
        mounted(row, move |cx, node| {
            let size = cx.observe_size(node);
            cx.effect(move |rt| {
                let size = size.get(rt);
                // A row that has not been laid out yet has no width.
                if size.width > 0.0 {
                    heights.update(rt, |heights| heights.insert(key, size.height));
                }
            });
        })
    }

    /// The button that opens the find bar, also reached with Ctrl+F.
    pub(super) fn button(self) -> impl View {
        button("Find")
            .shortcut(Keybind {
                key: Key::Character('f'),
                modifiers: Modifiers {
                    ctrl_key: true,
                    ..Modifiers::NONE
                },
            })
            .bg(tone(self.scheme, |p| p.raised))
            .on_click(move |cx, _| self.show(cx))
    }

    pub(super) fn bar(self) -> impl View {
        keyed(
            move |rt| self.open.get(rt),
            move |_, open| {
                if !open {
                    return vstack(()).display_none().boxed();
                }
                self.controls().boxed()
            },
        )
        .shrink(0.0)
    }

    fn controls(self) -> impl View {
        let scheme = self.scheme;
        let field = text_field(self.query, "Find in chat")
            .label("Find")
            .flex_1()
            .min_w(0.0)
            .on_key_down(move |cx, event| {
                if event.key == Key::Named(NamedKey::Enter) {
                    event.prevent_default();
                    let forward = !event.modifiers.shift_key;
                    self.go(cx, forward);
                }
            });
        let field = mounted(field, move |cx, node| {
            self.field.update(cx, |field| *field = Some(node));
            cx.request_focus(node);
        })
        .flex_1()
        .min_w(0.0);
        let tally = text(bind(move |rt| {
            let current = self.current.get(rt);
            self.found.with(rt, |found| {
                if found.query.is_empty() {
                    String::new()
                } else if let Some(index) = current.and_then(|id| found.position(id)) {
                    format!("{} of {}", index + 1, found.len())
                } else {
                    "No results".to_owned()
                }
            })
        }))
        .text_size(12.0)
        .text_color(tone(scheme, |p| p.muted));
        let arrow = move |label: &'static str, forward: bool| {
            button(label)
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| {
                    self.found.with(rt, |found| found.len() == 0)
                }))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| self.go(cx, forward))
        };
        hstack((
            field,
            tally,
            arrow("Previous match", false),
            arrow("Next match", true),
            button("Clear")
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| {
                    self.query.set(cx, String::new());
                    self.show(cx);
                }),
            button("Close find")
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| self.close(cx)),
        ))
        .items_center()
        .gap(8.0)
        .px(20.0)
        .on_key_down(move |cx, event| match event.key {
            Key::Named(NamedKey::Escape) => {
                event.prevent_default();
                self.close(cx);
            }
            Key::Named(NamedKey::ArrowUp) => {
                event.prevent_default();
                self.go(cx, false);
            }
            Key::Named(NamedKey::ArrowDown) => {
                event.prevent_default();
                self.go(cx, true);
            }
            _ => {}
        })
    }

    /// The border of a transcript card, marking the current match.
    pub(super) fn border(self, key: EntryKey) -> impl Fn(&mut Runtime) -> Color {
        move |rt| {
            let palette = theme::palette(self.scheme.get(rt));
            if self.is_current(rt, key) {
                palette.accent
            } else {
                palette.border
            }
        }
    }
}

/// Runs `mounted` with the node of `content`, which CrownUI does not otherwise
/// give to app code.
fn mounted<V: View>(
    content: V,
    mounted: impl FnOnce(&mut Cx, NodeId) + 'static,
) -> Element<Mounted<V, impl FnOnce(&mut Cx, NodeId) + 'static>> {
    Element::new(Mounted { content, mounted }).items_stretch()
}

struct Mounted<V, F> {
    content: V,
    mounted: F,
}

impl<V, F> Kind for Mounted<V, F>
where
    V: View,
    F: FnOnce(&mut Cx, NodeId) + 'static,
{
    const NAME: &'static str = "mounted";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        // Layout is a column by default, so this adds nothing to the height.
        let child = cx.build(self.content);
        cx.adopt_children(node, vec![child]);
        (self.mounted)(cx, child);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use rexcode_protocol::MessageId;

    use super::*;
    use crate::present::Speaker;

    fn entry(key: EntryKey, text: &str) -> Entry {
        Entry {
            key,
            speaker: Speaker::Assistant,
            text: text.into(),
            unsent: None,
        }
    }

    fn key(number: u128) -> EntryKey {
        EntryKey::Message(MessageId::new(NonZeroU128::MIN.saturating_add(number)))
    }

    #[test]
    fn counts_every_occurrence_without_regard_to_case() {
        let (first, second) = (key(1), key(2));
        let entries = [entry(first, "Frame, frame"), entry(second, "no FRAME")];
        let ids: Vec<_> = search(&entries, "fRaMe").iter().map(Match::id).collect();
        assert_eq!(ids, [(first, 0), (first, 1), (second, 0)]);
        assert!(search(&entries, "").is_empty());
        assert!(search(&entries, "zzz").is_empty());
    }

    #[test]
    fn stepping_wraps_in_both_directions() {
        assert_eq!(step(3, Some(2), true), Some(0));
        assert_eq!(step(3, Some(0), false), Some(2));
        assert_eq!(step(3, Some(1), true), Some(2));
        assert_eq!(step(3, Some(1), false), Some(0));
        assert_eq!(step(0, None, true), None);
    }

    #[test]
    fn rows_not_laid_out_count_as_the_estimate() {
        let entries = [entry(key(1), ""), entry(key(2), ""), entry(key(3), "")];
        let heights = HashMap::from([(entries[0].key, 200.0)]);
        assert_eq!(row_top(&entries, &heights, 2), 200.0 + ESTIMATED_ROW);
    }

    #[test]
    fn only_a_tall_row_is_scrolled_into() {
        assert_eq!(within_row(100.0, 300.0, 0.9), 0.0);
        assert_eq!(within_row(1000.0, 300.0, 0.0), 0.0);
        assert_eq!(within_row(1000.0, 300.0, 0.5), 400.0);
    }
}
