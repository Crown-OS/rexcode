//! Where each chat's transcript was scrolled, kept while other chats or screens
//! are shown.
//!
//! A position is a message and how far into it the viewport starts, because a
//! new list only estimates the heights of rows it has not laid out, which makes
//! pixel offsets meaningless across rebuilds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crownui::ext::{Key, Kind, NamedKey, NodeId};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::super::markdown::mounted;
use crate::index::Index;
use crate::present::{Entry, EntryKey, Speaker};

/// The height the transcript assumes for a row it has not laid out.
pub(super) const ROW_ESTIMATE: f32 = 72.0;
/// Closer than this to the wanted position counts as restored.
const TOLERANCE: f32 = 1.0;
/// Bounds the corrections, should layout never agree.
const MAX_CORRECTIONS: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Anchor {
    key: EntryKey,
    /// Used when the message is gone.
    index: usize,
    into_row: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Saved {
    follow: bool,
    anchor: Option<Anchor>,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            follow: true,
            anchor: None,
        }
    }
}

type Anchors = HashMap<ConversationId, Anchor>;

/// Compare against the launch snapshot at shutdown. A window that never
/// scrolled a chat must leave another window's saved position alone.
#[derive(Clone, Default)]
pub(in crate::ui) struct Positions {
    current: Rc<RefCell<HashMap<ConversationId, Saved>>>,
    initial: Rc<RefCell<Anchors>>,
}

impl Positions {
    pub(in crate::ui) fn load(&self, index: &Index) -> anyhow::Result<()> {
        let anchors: Anchors = index.load_sidecar("scroll")?;
        self.current.borrow_mut().extend(
            anchors
                .iter()
                .filter(|(_, a)| a.into_row.is_finite() && a.into_row >= 0.0)
                .map(|(&chat, &anchor)| {
                    (
                        chat,
                        Saved {
                            follow: false,
                            anchor: Some(anchor),
                        },
                    )
                }),
        );
        *self.initial.borrow_mut() = anchors;
        Ok(())
    }

    pub(in crate::ui) fn flush(&self, index: &Index) -> anyhow::Result<()> {
        let mut initial = self.initial.borrow_mut();
        let changed: Vec<_> = self
            .current
            .borrow()
            .iter()
            .filter_map(|(&id, saved)| {
                let anchor = saved.anchor.filter(|_| !saved.follow);
                (anchor != initial.get(&id).copied()).then_some((id, anchor))
            })
            .collect();
        if changed.is_empty() {
            return Ok(());
        }
        let apply = |stored: &mut Anchors| {
            for &(id, anchor) in &changed {
                if let Some(anchor) = anchor {
                    stored.insert(id, anchor);
                } else {
                    stored.remove(&id);
                }
            }
        };
        index.update_private_sidecar("scroll", apply)?;
        apply(&mut initial);
        Ok(())
    }
}

/// The position of one shown transcript.
#[derive(Clone)]
pub(super) struct Session {
    positions: Positions,
    chat: ConversationId,
    /// The anchor still being scrolled to, and the corrections spent on it.
    seeking: Rc<Cell<Option<(Anchor, u8)>>>,
    /// Only mounted rows keep a Tab stop, independent of transcript length.
    rows: Rc<RefCell<HashMap<EntryKey, NodeId>>>,
    /// The Tab stop in the transcript that was focused last.
    at: Rc<Cell<Option<NodeId>>>,
}

impl Session {
    pub(super) fn new(positions: Positions, chat: ConversationId) -> Self {
        Self {
            positions,
            chat,
            seeking: Rc::default(),
            rows: Rc::default(),
            at: Rc::default(),
        }
    }

    fn saved(&self) -> Saved {
        let positions = self.positions.current.borrow();
        positions.get(&self.chat).copied().unwrap_or_default()
    }

    fn save(&self, change: impl FnOnce(&mut Saved)) {
        change(
            self.positions
                .current
                .borrow_mut()
                .entry(self.chat)
                .or_default(),
        );
    }

    pub(super) fn follows(&self) -> bool {
        self.saved().follow
    }

    /// Starts restoring a scrolled-away position. Returns the offset to give
    /// the new list before it is built, which puts the anchor row on top.
    pub(super) fn restore(&self, entries: &[Entry]) -> Option<f32> {
        let saved = self.saved();
        let mut anchor = saved.anchor.filter(|_| !saved.follow)?;
        let last = entries.len().checked_sub(1)?;
        if let Some(index) = entries.iter().position(|entry| entry.key == anchor.key) {
            anchor.index = index;
        } else {
            anchor.index = anchor.index.min(last);
            anchor.key = entries.get(anchor.index)?.key;
            anchor.into_row = 0.0;
        }
        self.seeking.set(Some((anchor, 0)));
        Some(anchor.index as f32 * ROW_ESTIMATE)
    }

    /// Whether the transcript follows new text, which ends any restoring.
    pub(super) fn set_follow(&self, follow: bool) {
        if follow {
            self.seeking.set(None);
        }
        self.save(|saved| saved.follow = follow);
    }

    /// The user scrolled, which overrides a restore in progress.
    pub(super) fn scrolled(&self, follow: bool) {
        self.seeking.set(None);
        self.save(|saved| saved.follow = follow);
    }

    /// Takes where a row and the viewport are laid out. While restoring,
    /// returns how much further to scroll; afterwards, remembers the row at
    /// the top of the viewport.
    fn observe(
        &self,
        key: EntryKey,
        row: Rect,
        view: Rect,
        index: impl FnOnce() -> Option<usize>,
    ) -> Option<f32> {
        if row.size.width <= 0.0 || view.size.height <= 0.0 || self.follows() {
            return None;
        }
        if let Some((anchor, corrections)) = self.seeking.get() {
            if anchor.key != key {
                return None;
            }
            let distance = row.min_y() - (view.min_y() - anchor.into_row);
            if distance.abs() < TOLERANCE || corrections >= MAX_CORRECTIONS {
                self.seeking.set(None);
                return None;
            }
            self.seeking.set(Some((anchor, corrections + 1)));
            return Some(distance);
        }
        if row.min_y() <= view.min_y()
            && view.min_y() < row.max_y()
            && let Some(index) = index()
        {
            let into_row = view.min_y() - row.min_y();
            self.save(|saved| {
                saved.anchor = Some(Anchor {
                    key,
                    index,
                    into_row,
                });
            });
        }
        None
    }
}

/// What the rows of one transcript need to save and restore its position.
#[derive(Clone)]
pub(super) struct Tracker {
    pub(super) follow: Signal<bool>,
    pub(super) session: Session,
    pub(super) handle: ScrollHandle,
    /// Where the transcript is laid out.
    pub(super) viewport: Signal<Rect>,
    pub(super) entries: Signal<Vec<Entry>>,
}

impl Tracker {
    /// Where Tab or ⇧Tab goes from the stop focused in the row `key`: through
    /// its controls, then into the row next to it in history. `None` leaves
    /// the transcript the usual way.
    fn next_stop(&self, cx: &Cx, key: EntryKey, forward: bool) -> Option<NodeId> {
        let rows = self.session.rows.borrow();
        let own = stops(cx, *rows.get(&key)?);
        let at = self.session.at.get()?;
        let at = own.iter().position(|&stop| stop == at)?;
        let within = if forward {
            own.get(at + 1)
        } else {
            at.checked_sub(1).and_then(|before| own.get(before))
        };
        if let Some(&stop) = within {
            return Some(stop);
        }
        // History order, not screen order: rows out of view would otherwise
        // be interleaved with whatever else is at their height in the window.
        let neighbor = self.entries.with_untracked(cx, |entries| {
            let position = entries.iter().position(|entry| entry.key == key)?;
            let position = if forward {
                position.checked_add(1)?
            } else {
                position.checked_sub(1)?
            };
            entries.get(position).map(|entry| entry.key)
        })?;
        let mut stops = stops(cx, *rows.get(&neighbor)?).into_iter();
        if forward {
            stops.next()
        } else {
            stops.next_back()
        }
    }

    /// Wraps the view of the row `key` to make it a Tab stop and follow where
    /// it is laid out.
    pub(super) fn row(self, key: EntryKey, speaker: Speaker, content: impl View) -> impl View {
        let node = Rc::new(Cell::new(None));
        let focused = Rc::clone(&node);
        let at = Rc::clone(&self.session.at);
        let rows = Rc::clone(&self.session.rows);
        let label = match speaker {
            Speaker::You => "Your message",
            Speaker::Assistant => "Assistant message",
            Speaker::Notice => "Notice",
        };
        let keys = self.clone();
        let row = watch(content, move |cx, rect| {
            cx.effect(move |runtime| {
                let row = rect.get(runtime);
                let view = self.viewport.get(runtime);
                // Rows below the anchor can grow without moving it, yet make
                // room to scroll further.
                self.handle.content_size().get(runtime);
                let distance = self.session.observe(key, row, view, || {
                    self.entries.with_untracked(runtime, |entries| {
                        entries.iter().position(|entry| entry.key == key)
                    })
                });
                if let Some(distance) = distance {
                    let offset = self
                        .handle
                        .offset()
                        .with_untracked(runtime, |offset| *offset);
                    self.handle
                        .scroll_to_offset(runtime, Vector::new(offset.x, offset.y + distance));
                }
            });
        })
        .role(Role::Group)
        .label(label)
        .focusable(true)
        .rounded(12.0)
        .focus_visible(|style| style.ring(2.0, rgb(0x4c8dff)))
        .on_focus(move |_, _| at.set(focused.get()))
        .on_key_down(move |cx, event| {
            let modifiers = event.modifiers;
            if event.key != Key::Named(NamedKey::Tab)
                || modifiers.ctrl_key
                || modifiers.alt_key
                || modifiers.meta_key
                || event.is_default_prevented()
            {
                return;
            }
            if let Some(stop) = keys.next_stop(cx, key, !modifiers.shift_key) {
                event.prevent_default();
                // Revealing an older row mounts new content. Do not let a change
                // in the estimated height snap the viewport back to the tail.
                if modifiers.shift_key && keys.follow.with_untracked(cx, |v| *v) {
                    keys.session.scrolled(false);
                    keys.follow.set(cx, false);
                }
                keys.session.at.set(Some(stop));
                // Use the transcript's own viewport. Scrolling an outer container
                // as well can recycle the target before the next layout.
                let view = keys.viewport.with_untracked(cx, |v| *v);
                if let Some(node) = cx.tree().get(stop).filter(|_| view.size.height > 0.0) {
                    let row = node.geometry().window_rect;
                    let delta = if row.min_y() < view.min_y() || row.size.height > view.size.height
                    {
                        row.min_y() - view.min_y()
                    } else {
                        (row.max_y() - view.max_y()).max(0.0)
                    };
                    let offset = keys.handle.offset().with_untracked(cx, |v| *v);
                    if delta.abs() > 0.01 {
                        keys.handle
                            .scroll_to_offset(cx, Vector::new(offset.x, offset.y + delta));
                    }
                    cx.request_focus_without_scrolling(stop);
                } else {
                    cx.request_focus(stop);
                }
            }
        });
        mounted(row, move |cx, row| {
            node.set(Some(row));
            rows.borrow_mut().insert(key, row);
            cx.on_cleanup(move |_| {
                let mut rows = rows.borrow_mut();
                // Reconciliation can mount the replacement before retiring this row.
                if rows.get(&key) == Some(&row) {
                    rows.remove(&key);
                }
            });
        })
    }
}

/// The Tab stops of a row in reading order: the row, then its controls.
fn stops(cx: &Cx, row: NodeId) -> Vec<NodeId> {
    let mut found = Vec::new();
    let mut unvisited = vec![row];
    while let Some(id) = unvisited.pop() {
        if let Some(element) = cx.tree().get(id) {
            if element.is_focusable() {
                found.push(id);
            }
            unvisited.extend(element.children().iter().rev().copied());
        }
    }
    found
}

pub(super) struct Watch<V, F> {
    content: V,
    watch: F,
}

impl<V, F> Kind for Watch<V, F>
where
    V: View,
    F: FnOnce(&mut Cx, Signal<Rect>) + 'static,
{
    const NAME: &'static str = "watch_rect";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        let child = cx.build(self.content);
        cx.adopt_children(node, vec![child]);
        let rect = cx.observe_rect(node);
        (self.watch)(cx, rect);
    }
}

/// A column around `content` whose place in the window is handed to `watch`.
pub(super) fn watch<V, F>(content: V, watch: F) -> Element<Watch<V, F>>
where
    V: View,
    F: FnOnce(&mut Cx, Signal<Rect>) + 'static,
{
    Element::new(Watch { content, watch })
        .flex_col()
        .items_stretch()
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use rexcode_protocol::MessageId;

    use super::*;

    fn chat_id(number: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(number))
    }

    fn entry(number: u128) -> Entry {
        Entry {
            key: EntryKey::Message(MessageId::new(NonZeroU128::MIN.saturating_add(number))),
            speaker: Speaker::Assistant,
            text: String::new(),
            unsent: None,
        }
    }

    fn rect(y: f32, height: f32) -> Rect {
        Rect::new(Point::new(0.0, y), Size::new(300.0, height))
    }

    /// Scrolls away with the viewport 30 into the second of three rows.
    fn scrolled_away(positions: &Positions, chat: ConversationId, entries: &[Entry]) {
        let session = Session::new(positions.clone(), chat);
        session.scrolled(false);
        let view = rect(100.0, 400.0);
        session.observe(entries[0].key, rect(-50.0, 120.0), view, || Some(0));
        session.observe(entries[1].key, rect(70.0, 200.0), view, || Some(1));
        session.observe(entries[2].key, rect(270.0, 200.0), view, || Some(2));
    }

    #[test]
    fn a_chat_follows_until_scrolled_away_and_chats_are_independent() {
        let positions = Positions::default();
        let (first, second) = (chat_id(1), chat_id(2));
        let entries = [entry(1), entry(2), entry(3)];
        assert!(Session::new(positions.clone(), first).follows());
        scrolled_away(&positions, first, &entries);

        assert!(!Session::new(positions.clone(), first).follows());
        let other = Session::new(positions.clone(), second);
        assert!(other.follows());
        assert_eq!(other.restore(&entries), None);
    }

    #[test]
    fn mid_scroll_survives_restart_and_other_windows() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let index = Index::new(temp.path().join("list.json"));
        let (first, second) = (chat_id(1), chat_id(2));
        let entries = [entry(1), entry(2), entry(3)];
        for id in [first, second] {
            let positions = Positions::default();
            scrolled_away(&positions, id, &entries);
            positions.flush(&index)?;
        }
        let restored = Positions::default();
        restored.load(&index)?;
        let pane = Session::new(restored.clone(), first);
        assert_eq!(pane.restore(&[]), None);
        assert_eq!(pane.restore(&entries), Some(ROW_ESTIMATE));
        assert_eq!(
            pane.observe(
                entries[1].key,
                rect(100.0, 200.0),
                rect(100.0, 400.0),
                || Some(1)
            ),
            Some(30.0)
        );
        pane.scrolled(true);
        restored.flush(&index)?;
        let reopened = Positions::default();
        reopened.load(&index)?;
        assert!(Session::new(reopened.clone(), first).follows());
        assert!(!Session::new(reopened, second).follows());
        Ok(())
    }

    #[test]
    fn restoring_corrects_to_the_same_place_in_the_same_message() {
        let positions = Positions::default();
        let chat = chat_id(1);
        let mut entries = vec![entry(1), entry(2), entry(3)];
        scrolled_away(&positions, chat, &entries);
        // A message arrived above while another chat was shown.
        entries.insert(0, entry(4));
        let key = entries[2].key;

        let session = Session::new(positions, chat);
        assert_eq!(session.restore(&entries), Some(2.0 * ROW_ESTIMATE));
        let view = rect(100.0, 400.0);
        assert_eq!(
            session.observe(entries[1].key, rect(100.0, 90.0), view, || Some(1)),
            None
        );
        assert_eq!(
            session.observe(key, rect(100.0, 200.0), view, || Some(2)),
            Some(30.0)
        );
        assert_eq!(
            session.observe(key, rect(70.0, 200.0), view, || Some(2)),
            None
        );
        assert!(session.seeking.get().is_none());
    }

    #[test]
    fn scrolling_or_sending_ends_a_restore() {
        let positions = Positions::default();
        let chat = chat_id(1);
        let entries = [entry(1), entry(2), entry(3)];
        scrolled_away(&positions, chat, &entries);

        let session = Session::new(positions.clone(), chat);
        session.restore(&entries);
        session.scrolled(false);
        assert!(session.seeking.get().is_none());

        session.restore(&entries);
        session.set_follow(true);
        assert!(session.seeking.get().is_none());
        assert_eq!(Session::new(positions, chat).restore(&entries), None);
    }

    #[test]
    fn a_missing_message_falls_back_to_its_old_position() {
        let positions = Positions::default();
        let chat = chat_id(1);
        let entries = [entry(1), entry(2), entry(3)];
        scrolled_away(&positions, chat, &entries);

        let session = Session::new(positions, chat);
        let remaining = [entries[0].clone(), entries[2].clone()];
        assert_eq!(session.restore(&remaining), Some(ROW_ESTIMATE));
        assert_eq!(session.restore(&[]), None);
    }
}
