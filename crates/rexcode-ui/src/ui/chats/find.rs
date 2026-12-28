//! Find in the transcript of the selected chat.
//!
//! The variable list mounts only the rows near the viewport and cannot scroll
//! to a row by index, so the heights its rows lay out to are recorded here to
//! work out where a row is, the same way the list places them.
//!
//! A jump first scrolls to the top of the match's row, which mounts it. Once the
//! matching text is laid out, its place in the row and the line holding the
//! match give the final offset.

use std::collections::HashMap;
use std::rc::Rc;

use crownui::ext::{Key, Keybind, Modifiers, NamedKey, NodeId};
use crownui::prelude::*;

use super::super::markdown::{Document, Segment, TextHook, mounted};
use super::super::theme::typography::sized;
use super::super::theme::{self, tone};
use crate::present::{Entry, EntryKey, Speaker};

/// The height the transcript list assumes for a row it has not laid out.
use super::scroll::ROW_ESTIMATE as ESTIMATED_ROW;

/// One occurrence of the query.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Match {
    key: EntryKey,
    /// Which occurrence within its entry, so it stays current as text streams.
    ordinal: usize,
    /// The shown text holding it, and the byte it starts at there.
    segment: Segment,
    offset: usize,
}

/// Where the text and row of a jump are laid out.
#[derive(Clone, Copy, PartialEq)]
struct Probe {
    node: NodeId,
    text: Rect,
    row: Rect,
    /// The list clamps to this, so a jump is tried again when it changes.
    content_height: f32,
}

/// Bounds the corrections of one jump, should layout never agree.
const MAX_CORRECTIONS: u8 = 16;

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

/// Appends the occurrences in one entry, in reading order. Replies are searched
/// as they are shown, which `document` parses.
fn search_entry(entry: &Entry, needle: &str, document: &mut Document, matches: &mut Vec<Match>) {
    let before = matches.len();
    // `text` starts at byte `base` of the shown text.
    let mut add = |segment, base: usize, text: &str| {
        let lower = text.to_lowercase();
        // Lowercasing can change lengths, so offsets are mapped back to `text`.
        let mut characters = text.chars();
        let (mut offset, mut lowered) = (0, 0);
        for (start, _) in lower.match_indices(needle) {
            while lowered < start {
                let Some(character) = characters.next() else {
                    break;
                };
                offset += character.len_utf8();
                lowered += character.to_lowercase().map(char::len_utf8).sum::<usize>();
            }
            matches.push(Match {
                key: entry.key,
                ordinal: matches.len() - before,
                segment,
                offset: base + offset,
            });
        }
    };
    if entry.speaker == Speaker::Assistant {
        document.update(&entry.text);
        for (segment, base, text) in document.segments() {
            add(segment, base, text);
        }
    } else {
        let text = if entry.speaker == Speaker::You {
            crate::model::split_message(&entry.text).0
        } else {
            &entry.text
        };
        add((0, 0), 0, text);
    }
}

fn search(entries: &[Entry], query: &str) -> Vec<Match> {
    let needle = query.to_lowercase();
    let mut matches = Vec::new();
    if !needle.is_empty() {
        for entry in entries {
            search_entry(entry, &needle, &mut Document::default(), &mut matches);
        }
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

/// The first height in a text of `height` for which `reaches` the match, to
/// within a pixel. `reaches` is false above the match's line and true from it.
fn line_top(height: f32, mut reaches: impl FnMut(f32) -> bool) -> f32 {
    let (mut above, mut below) = (0.0, height.max(0.0));
    while below - above > 1.0 {
        let middle = f32::midpoint(above, below);
        if reaches(middle) {
            below = middle;
        } else {
            above = middle;
        }
    }
    above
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
    follow: Signal<bool>,
    open: Signal<bool>,
    query: Signal<String>,
    found: Memo<Found>,
    current: Signal<Option<(EntryKey, usize)>>,
    heights: Store<HashMap<EntryKey, f32>>,
    /// A jump not yet confirmed on screen. Its number tells apart
    /// measurements made for earlier jumps.
    jump: Signal<Option<(u64, Match)>>,
    /// The number and corrections of the latest jump.
    spent: Store<(u64, u8)>,
    text_rect: Signal<Option<(u64, NodeId, Rect)>>,
    row_rect: Signal<Option<(u64, Rect)>>,
    field: Store<Option<NodeId>>,
}

impl Find {
    pub(super) fn new(
        cx: &mut Cx,
        scheme: Signal<crate::ui::theme::Look>,
        entries: Signal<Vec<Entry>>,
        history_version: Signal<u64>,
        handle: ScrollHandle,
        follow: Signal<bool>,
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
        // Kept between deltas, so only the end of a streaming reply is reparsed.
        let mut document = Document::default();
        let found = cx.memo(move |rt| {
            let query = query.get(rt);
            let history = history.get(rt);
            let mut tail = Vec::new();
            if !query.is_empty() {
                let needle = query.to_lowercase();
                entries.with(rt, |rows| {
                    if let Some(entry) = rows.last() {
                        search_entry(entry, &needle, &mut document, &mut tail);
                    }
                });
            }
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
            jump: cx.signal(None),
            spent: cx.store((0, 0)),
            text_rect: cx.signal(None),
            row_rect: cx.signal(None),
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
                find.cancel(rt);
                if let Some(target) = target {
                    find.reveal(rt, target);
                }
            }
        });
        find
    }

    /// Where the list places the row of `key`.
    fn row_offset(self, rt: &mut Runtime, key: EntryKey) -> Option<f32> {
        self.entries.with_untracked(rt, |entries| {
            let position = entries.iter().position(|entry| entry.key == key)?;
            self.heights
                .with(rt, |heights| Some(row_top(entries, heights, position)))
        })
    }

    fn reveal(self, rt: &mut Runtime, target: Match) {
        let Some(top) = self.row_offset(rt, target.key) else {
            return;
        };
        // Streaming text must not pull the view away from the match.
        self.follow.update(rt, |follow| *follow = false);
        let mut seq = 0;
        self.spent.update(rt, |spent| {
            *spent = (spent.0 + 1, 0);
            seq = spent.0;
        });
        self.text_rect.set(rt, None);
        self.row_rect.set(rt, None);
        self.handle.scroll_to_offset(rt, Vector::new(0.0, top));
        self.jump.set(rt, Some((seq, target)));
    }

    /// The match of the pending jump.
    fn pending(self, rt: &Runtime) -> Option<Match> {
        self.jump
            .with_untracked(rt, |jump| jump.map(|(_, target)| target))
    }

    fn cancel(self, rt: &mut Runtime) {
        if self.pending(rt).is_some() {
            self.jump.set(rt, None);
        }
    }

    /// Scrolls the match of the pending jump a third of the way down the
    /// viewport, and ends the jump once it is found there.
    fn settle(self, cx: &mut Cx, probe: Probe) {
        let Some(target) = self.pending(cx) else {
            return;
        };
        let row = self.row_offset(cx, target.key);
        let Some(row) = row.filter(|_| !self.follow.with_untracked(cx, |follow| *follow)) else {
            self.cancel(cx);
            return;
        };
        // Far to the right of any line, which finds the end of the line at `y`.
        let hit = |cx: &Cx, y| cx.hit_test_text(probe.node, Point::new(1.0e6, y));
        // Without a kept layout, the top of the text is the best there is.
        let line = if hit(cx, 0.0).is_some() {
            line_top(probe.text.size.height, |y| {
                hit(cx, y).is_some_and(|hit| hit.cluster.end > target.offset)
            })
        } else {
            0.0
        };
        let viewport = self.handle.size().with_untracked(cx, |size| size.height);
        let inside = probe.text.min_y() - probe.row.min_y() + line;
        let wanted =
            (row + inside - viewport / 3.0).clamp(0.0, (probe.content_height - viewport).max(0.0));
        let offset = self.handle.offset().with_untracked(cx, |offset| offset.y);
        let mut corrections = 0;
        self.spent.update(cx, |spent| {
            spent.1 += 1;
            corrections = spent.1;
        });
        if (offset - wanted).abs() < 1.0 || corrections > MAX_CORRECTIONS {
            self.cancel(cx);
        } else {
            self.handle.scroll_to_offset(cx, Vector::new(0.0, wanted));
        }
    }

    /// Takes no space. Finishes jumps: only building a view gives access to
    /// text layouts once an effect has seen that they exist.
    fn settler(self) -> impl View {
        keyed(
            move |rt: &mut Runtime| -> Option<Probe> {
                let (seq, _) = self.jump.get(rt)?;
                let (text_seq, node, text) = self.text_rect.get(rt)?;
                let (row_seq, row) = self.row_rect.get(rt)?;
                let content_height = self.handle.content_size().get(rt).height;
                (text_seq == seq && row_seq == seq).then_some(Probe {
                    node,
                    text,
                    row,
                    content_height,
                })
            },
            move |cx, probe| {
                if let Some(probe) = probe {
                    self.settle(cx, probe);
                }
                vstack(()).display_none()
            },
        )
        .display_none()
    }

    /// Watches the texts of the row `key` for the match of a jump.
    pub(super) fn text_hook(self, key: EntryKey) -> TextHook {
        Rc::new(move |cx, segment, node| {
            cx.keep_text_layout(node);
            let rect = cx.observe_rect(node);
            cx.effect(move |rt| {
                let Some((seq, target)) = self.jump.get(rt) else {
                    return;
                };
                if (target.key, target.segment) != (key, segment) {
                    return;
                }
                let rect = rect.get(rt);
                if rect.size.width > 0.0 {
                    self.text_rect.set(rt, Some((seq, node, rect)));
                }
            });
        })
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

    /// Whether the find bar is shown.
    pub(super) fn is_open(self, rt: &mut Runtime) -> bool {
        self.open.get(rt)
    }

    pub(super) fn close(self, cx: &mut Cx) {
        self.cancel(cx);
        self.field.update(cx, |field| *field = None);
        self.query.set(cx, String::new());
        self.open.set(cx, false);
        // Resume following only if the view was left at the end.
        let at_end = super::at_end(cx, self.handle);
        self.follow.update(cx, |follow| *follow = at_end);
    }

    /// The user scrolled, so an unfinished jump must not move the view.
    pub(super) fn user_scrolled(self, rt: &mut Runtime) {
        self.cancel(rt);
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
            let rect = cx.observe_rect(node);
            cx.effect(move |rt| {
                let Some((seq, target)) = self.jump.get(rt) else {
                    return;
                };
                if target.key != key {
                    return;
                }
                let rect = rect.get(rt);
                if rect.size.width > 0.0 {
                    self.row_rect.set(rt, Some((seq, rect)));
                }
            });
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
                vstack((self.controls(), self.settler()))
                    .items_stretch()
                    .boxed()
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
        .text_size(sized(12.0))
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::num::NonZeroU128;

    use crownui::ext::Ui;
    use rexcode_protocol::MessageId;

    use super::*;
    use crate::ui::theme::Look;
    use crate::ui::theme::preferences::TextWeight;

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
    fn a_match_after_many_short_paragraphs_is_placed_in_its_own_block() {
        let text = format!("{}{} needle", "a\n\n".repeat(200), "giant ".repeat(2000));
        let found = search(&[entry(key(1), &text)], "needle");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].segment, (200, 0));
        assert_eq!(found[0].offset, "giant ".len() * 2000 + 1);
    }

    #[test]
    fn offsets_are_in_the_shown_text_even_when_lowercasing_grows_it() {
        let found = search(&[entry(key(1), "## İİ x İ x")], "x");
        let offsets: Vec<_> = found.iter().map(|found| found.offset).collect();
        assert_eq!(offsets, ["İİ ".len(), "İİ x İ ".len()]);
        // Hidden markers are not matches in a reply, but are in a message.
        let mut message = entry(key(2), "## title");
        assert!(search(std::slice::from_ref(&message), "#").is_empty());
        message.speaker = Speaker::You;
        assert_eq!(search(&[message], "#").len(), 2);
    }

    #[test]
    fn pictures_are_not_searched_and_no_match_spans_one() {
        let count = |text: &str, query| search(&[entry(key(1), text)], query).len();
        assert_eq!(count("A shot ![shot](a.png) of the shot.", "shot"), 2);
        assert_eq!(count("Fi![x](a.png)sh", "fish"), 0);
        assert_eq!(count("![shot](shot.png)\n- ![shot](shot.png)", "shot"), 0);
        assert_eq!(
            count("`![shot](a.png)`\n```\n![shot](a.png)\n```", "shot"),
            2
        );
        let found = search(&[entry(key(1), "é ![x](x.png) x")], "x");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].offset, "é ![x](x.png) ".len());
    }

    #[test]
    fn the_line_of_a_match_is_found_by_bisection() {
        let top = line_top(4000.0, |y| y >= 2500.0);
        assert!((2499.0..2500.0).contains(&top), "{top}");
        assert_eq!(line_top(20.0, |_| true), 0.0);
    }

    #[test]
    fn scrolling_closing_the_query_or_changing_it_ends_a_jump() {
        let done = Rc::new(Cell::new(false));
        let ran = Rc::clone(&done);
        let _ui = Ui::new(mounted(vstack(()), move |cx, _| {
            let scheme = cx.signal(Look {
                hide_emails: false,
                scheme: ColorScheme::Dark,
                accent: None,
                weight: TextWeight::default(),
            });
            let entries = cx.signal(vec![entry(key(1), "one two")]);
            let version = cx.signal(0);
            let handle = ScrollHandle::new(cx);
            let follow = cx.signal(true);
            let find = Find::new(cx, scheme, entries, version, handle, follow);
            let target = |cx: &Cx| find.pending(cx).map(|found| found.offset);
            let flush = |cx: &mut Cx| assert!(cx.flush().is_ok());

            find.query.set(cx, "one".into());
            flush(cx);
            assert_eq!(target(cx), Some(0));
            assert!(!follow.with_untracked(cx, |follow| *follow));
            find.user_scrolled(cx);
            flush(cx);
            assert_eq!(target(cx), None);

            find.query.set(cx, "two".into());
            flush(cx);
            assert_eq!(target(cx), Some(4));
            find.query.set(cx, "missing".into());
            flush(cx);
            assert_eq!(target(cx), None);

            find.query.set(cx, "one".into());
            flush(cx);
            find.close(cx);
            flush(cx);
            assert_eq!(target(cx), None);
            ran.set(true);
        }));
        assert!(done.get());
    }
}
