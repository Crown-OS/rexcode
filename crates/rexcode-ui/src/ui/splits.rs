//! Chats side by side: the selected chat, shown by [`chats`], and up to five
//! more in panes of their own, all fed by the one controller.
//!
//! Each side pane borrows one of a fixed set of signal slots for as long as it
//! is open, so that a streamed delta touches only the last row of one pane.

mod attach;

use std::ffi::OsStr;

use crownui::ext::{Key, NamedKey, NodeId};
use crownui::prelude::*;
use rexcode_protocol::{ConversationId, Message};

use self::attach::Attach;

use super::chats::{Place, ROW_ESTIMATE};
use super::theme::typography::sized;
use super::theme::{self, tone};
use super::{App, accented, chats, set};
use crate::Controller;
use crate::model::{Conversation, MAX_PANES, Model, Reference};
use crate::present::{Entry, EntryKey, PaneChrome, Speaker, transcript_changes};

const SLOTS: usize = MAX_PANES - 1;
const GAP: f32 = 8.0;
/// Panes narrower or shorter than this wrap onto more rows, which scroll.
const MIN_WIDTH: f32 = 340.0;
const MIN_HEIGHT: f32 = 380.0;
/// The least a pane can be resized to.
const FLOOR_WIDTH: f32 = 288.0;
const FLOOR_HEIGHT: f32 = 260.0;
/// How far an arrow key moves a divider, without and with Shift.
const STEP: f32 = 16.0;
const BIG_STEP: f32 = 64.0;

/// An open side pane and the slot holding what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PaneRef {
    id: ConversationId,
    slot: usize,
}

#[derive(Clone, Copy)]
struct Slot {
    version: Version,
    entries: Signal<Vec<Entry>>,
    draft: Signal<String>,
    /// Chats attached to the draft.
    attached: Signal<Vec<Reference>>,
    chrome: Signal<PaneChrome>,
}

#[derive(Clone, Copy)]
pub(super) struct Panes {
    /// The side panes in the order shown.
    open: Signal<Vec<PaneRef>>,
    slots: [Slot; SLOTS],
    /// Column and row lengths as last resized, empty while even. Indexed by
    /// [`Axis`], and kept here so they outlast the grid.
    weights: [Signal<Vec<f32>>; 2],
}

impl Panes {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            open: cx.signal(Vec::new()),
            slots: std::array::from_fn(|_| Slot {
                version: cx.signal(None),
                entries: cx.signal(Vec::new()),
                draft: cx.signal(String::new()),
                attached: cx.signal(Vec::new()),
                chrome: cx.signal(PaneChrome::default()),
            }),
            weights: std::array::from_fn(|_| cx.signal(Vec::new())),
        }
    }

    /// Whether a side pane for `id` can be added.
    pub(super) fn accepts(self, runtime: &mut Runtime, id: ConversationId) -> bool {
        self.open.with(runtime, |open| {
            open.len() < SLOTS && open.iter().all(|pane| pane.id != id)
        })
    }

    /// The width that keeps the side by side panes usable, or zero for a chat
    /// alone, which makes no claim on the rest of the window.
    pub(super) fn least_width(self, runtime: &mut Runtime) -> f32 {
        row_width(self.open.with(runtime, Vec::len) + 1)
    }
}

/// How many panes go side by side when there is room.
fn preferred_columns(panes: usize) -> usize {
    match panes {
        0 | 1 => 1,
        2 => 2,
        3 => 3,
        4 => 2,
        _ => 3,
    }
}

fn row_width(panes: usize) -> f32 {
    match preferred_columns(panes) {
        1 => 0.0,
        across => MIN_WIDTH * across as f32 + GAP * (across - 1) as f32,
    }
}

/// Gives each of `ids` a slot, keeping the one it already had.
fn assign(previous: &[PaneRef], ids: &[ConversationId]) -> Vec<PaneRef> {
    let kept = |id| {
        previous
            .iter()
            .find(|pane| pane.id == id)
            .map(|pane| pane.slot)
    };
    let mut used = [false; SLOTS];
    for slot in ids.iter().filter_map(|&id| kept(id)) {
        used[slot] = true;
    }
    ids.iter()
        .filter_map(|&id| {
            let slot = kept(id).or_else(|| {
                let free = used.iter().position(|used| !used)?;
                used[free] = true;
                Some(free)
            })?;
            Some(PaneRef { id, slot })
        })
        .collect()
}

pub(super) type Version = Signal<Option<(ConversationId, u64)>>;

/// The journal is append-only. No entry can have changed at the same
/// sequence within a chat, even when the surrounding controls changed.
pub(super) fn refresh(
    cx: &mut Cx,
    entries: Signal<Vec<Entry>>,
    version: Version,
    selected: Option<(ConversationId, &Conversation)>,
) -> bool {
    let next = selected.map(|(id, chat)| (id, chat.through()));
    if version.with_untracked(cx, |previous| *previous == next) {
        return false;
    }
    version.set(cx, next);
    let Some((_, chat)) = selected else {
        entries.set(cx, Vec::new());
        return true;
    };
    let Some((keep, added)) = entries.with_untracked(cx, |shown| transcript_changes(shown, chat))
    else {
        return false;
    };
    entries.update(cx, |shown| {
        shown.truncate(keep);
        shown.extend(added);
    });
    true
}

/// Brings the side panes up to date with the model.
pub(super) fn publish(cx: &mut Cx, panes: Panes, model: &Model) {
    let previous = panes.open.with_untracked(cx, Vec::clone);
    let next = assign(&previous, model.beside());
    for pane in &next {
        let Some(chat) = model.conversation(pane.id) else {
            continue;
        };
        let slot = panes.slots[pane.slot];
        refresh(cx, slot.entries, slot.version, Some((pane.id, chat)));
        set(cx, slot.draft, chat.draft().to_owned());
        if slot
            .attached
            .with_untracked(cx, |old| old != chat.attached())
        {
            slot.attached.set(cx, chat.attached().to_vec());
        }
        set(cx, slot.chrome, PaneChrome::of(chat));
    }
    let freed: Vec<usize> = previous
        .iter()
        .map(|pane| pane.slot)
        .filter(|slot| next.iter().all(|pane| pane.slot != *slot))
        .collect();
    set(cx, panes.open, next);
    // Let go of the transcripts of closed panes.
    for slot in freed {
        refresh(
            cx,
            panes.slots[slot].entries,
            panes.slots[slot].version,
            None,
        );
    }
}

/// Copies the grown text of `tail` into the last row, if that row shows it.
fn patch(runtime: &mut Runtime, entries: Signal<Vec<Entry>>, tail: &Message) -> bool {
    let shown = entries.with_untracked(runtime, |rows| {
        rows.last()
            .is_some_and(|row| row.key == EntryKey::Message(tail.id))
    });
    if shown {
        entries.update(runtime, |rows| {
            if let Some(last) = rows.last_mut() {
                // Only same-ID AssistantDelta events enter this path. No
                // snapshot or edit can replace the prefix between frames.
                if let Some(added) = tail.text.get(last.text.len()..) {
                    last.text.push_str(added);
                } else {
                    last.text.clone_from(&tail.text);
                }
            }
        });
    }
    shown
}

/// Shows streamed text in whichever panes hold the `streamed` chats. `primary`
/// is the transcript of the selected chat. Returns false if a pane needs more
/// than its last row changed.
pub(super) fn stream(
    cx: &mut Cx,
    panes: Panes,
    primary: (Signal<Vec<Entry>>, Version),
    model: &Model,
    streamed: &[ConversationId],
) -> bool {
    streamed.iter().all(|&id| {
        let entries = if model.selected() == Some(id) {
            Some(primary)
        } else {
            panes.open.with_untracked(cx, |open| {
                let pane = open.iter().find(|pane| pane.id == id)?;
                let slot = panes.slots[pane.slot];
                Some((slot.entries, slot.version))
            })
        };
        // A chat that is not shown has nothing to redraw.
        let Some((entries, version)) = entries else {
            return true;
        };
        let Some(chat) = model.conversation(id) else {
            return false;
        };
        if !chat.tail().is_some_and(|tail| patch(cx, entries, tail)) {
            return false;
        }
        version.set(cx, Some((id, chat.through())));
        true
    })
}

fn columns(panes: usize, width: f32) -> usize {
    let fit = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.0) as usize;
    preferred_columns(panes).min(fit)
}

/// The least length of each of `count` tracks sharing `length`: `floor`, or
/// an even share when there is not room for that.
fn pane_floor(length: f32, count: usize, floor: f32) -> f32 {
    floor.min(length / count.max(1) as f32).max(0.0)
}

/// Lengths of `count` tracks filling `length` in proportion to `weights`, none
/// under its floor. Weights made for another number of tracks count as even.
fn resolve(weights: &[f32], count: usize, length: f32, floor: f32) -> Vec<f32> {
    if weights.len() != count || !weights.iter().all(|w| w.is_finite() && *w > 0.0) {
        return vec![length / count.max(1) as f32; count];
    }
    let least = pane_floor(length, count, floor);
    let mut pinned = vec![false; count];
    loop {
        let (mut weight, mut free) = (0.0, length);
        for (w, &pinned) in weights.iter().zip(&pinned) {
            if pinned {
                free -= least;
            } else {
                weight += w;
            }
        }
        let mut changed = false;
        for (w, pinned) in weights.iter().zip(&mut pinned) {
            if !*pinned && w / weight * free < least {
                *pinned = true;
                changed = true;
            }
        }
        if !changed {
            return weights
                .iter()
                .zip(&pinned)
                .map(|(w, &pinned)| if pinned { least } else { w / weight * free })
                .collect();
        }
    }
}

/// Moves the boundary after track `index` by `delta`, trading length between
/// the two tracks beside it only.
fn shift(sizes: &mut [f32], index: usize, delta: f32, floor: f32) {
    let Some([before, after]) = sizes.get_mut(index..index + 2) else {
        return;
    };
    let pair = *before + *after;
    let least = pane_floor(pair, 2, floor);
    *before = (*before + delta).clamp(least, pair - least);
    *after = pair - *before;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Axis {
    Columns,
    Rows,
}

impl Axis {
    fn floor(self) -> f32 {
        match self {
            Self::Columns => FLOOR_WIDTH,
            Self::Rows => FLOOR_HEIGHT,
        }
    }
}

/// The column widths and row heights of the grid, before rounding.
#[derive(Clone, Debug, Default, PartialEq)]
struct Tracks {
    widths: Vec<f32>,
    heights: Vec<f32>,
}

impl Tracks {
    fn of(panes: usize, room: Size, columns_at: &[f32], rows_at: &[f32]) -> Self {
        // Not laid out yet.
        if room.width <= 0.0 || room.height <= 0.0 {
            return Self {
                widths: vec![MIN_WIDTH],
                heights: vec![MIN_HEIGHT; panes],
            };
        }
        let across = columns(panes, room.width);
        let down = panes.div_ceil(across).max(1);
        let width = room.width - GAP * (across - 1) as f32;
        // Rows that do not fit keep their height and scroll.
        let height = (room.height - GAP * (down - 1) as f32).max(MIN_HEIGHT * down as f32);
        Self {
            widths: resolve(columns_at, across, width, FLOOR_WIDTH),
            heights: resolve(rows_at, down, height, FLOOR_HEIGHT),
        }
    }

    fn along(&self, axis: Axis) -> &[f32] {
        match axis {
            Axis::Columns => &self.widths,
            Axis::Rows => &self.heights,
        }
    }

    /// The size of the cell at `index`, counting along rows.
    fn cell(&self, index: usize) -> Size {
        let across = self.widths.len().max(1);
        let length = |sizes: &[f32], at: usize| sizes.get(at).copied().unwrap_or_default().floor();
        Size::new(
            length(&self.widths, index % across),
            length(&self.heights, index / across),
        )
    }

    /// The length of the first `count` tracks and the gaps between them.
    fn span(&self, axis: Axis, count: usize) -> f32 {
        let sizes = self.along(axis);
        let count = count.min(sizes.len());
        sizes[..count].iter().map(|size| size.floor()).sum::<f32>()
            + GAP * count.saturating_sub(1) as f32
    }
}

/// Keeps `size` at the laid out size of `view`.
struct Measured<V> {
    view: V,
    size: Signal<Size>,
}

impl<V: View> View for Measured<V> {
    fn build(self, cx: &mut Cx) -> NodeId {
        let node = self.view.build(cx);
        let observed = cx.observe_size(node);
        let size = self.size;
        cx.effect(move |runtime| {
            let observed = observed.get(runtime);
            // Zero is a hidden view, which says nothing about the room.
            if observed.width > 0.0 {
                set(runtime, size, observed);
            }
        });
        node
    }
}

/// The Chats screen.
pub(super) fn view(app: App) -> impl View {
    let open = app.ui.panes.open;
    keyed(
        move |rt| open.with(rt, Vec::is_empty),
        move |cx, alone| {
            if alone {
                chats::view(app.clone()).boxed()
            } else {
                grid(cx, app.clone()).boxed()
            }
        },
    )
    .flex_1()
    .min_h(0.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Cell {
    /// The selected chat. It stays mounted while side panes come and go.
    Primary,
    Side(PaneRef),
    /// The handle after a column or row, laid over the gap.
    Divider(Axis, usize),
}

fn cell_key(cell: &Cell) -> Cell {
    *cell
}

fn grid(cx: &mut Cx, app: App) -> impl View + use<> {
    let open = app.ui.panes.open;
    let weights = app.ui.panes.weights;
    let scheme = app.ui.scheme;
    let room = cx.signal(Size::ZERO);
    let tracks = cx.signal(Tracks::default());
    let cells = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let panes = open.with(runtime, Vec::len) + 1;
        let room = room.get(runtime);
        let [columns_at, rows_at] = weights.map(|w| w.with(runtime, Vec::clone));
        let next = Tracks::of(panes, room, &columns_at, &rows_at);
        set(runtime, tracks, next);
    });
    cx.effect(move |runtime| {
        let (across, down) = tracks.with(runtime, |t| (t.widths.len(), t.heights.len()));
        let mut next: Vec<Cell> = open.with(runtime, |open| {
            std::iter::once(Cell::Primary)
                .chain(open.iter().map(|&pane| Cell::Side(pane)))
                .collect()
        });
        next.extend((1..across).map(|i| Cell::Divider(Axis::Columns, i - 1)));
        next.extend((1..down).map(|i| Cell::Divider(Axis::Rows, i - 1)));
        set(runtime, cells, next);
    });
    let content = for_each(cells, cell_key, move |cx, item| {
        let cell = item.with_untracked(cx, |cell| *cell);
        let (pane, side) = match cell {
            Cell::Primary => (chats::view(app.clone()).boxed(), None),
            Cell::Side(pane) => (side_pane(cx, app.clone(), pane).boxed(), Some(pane)),
            Cell::Divider(axis, index) => {
                return divider_handle(cx, scheme, weights, tracks, axis, index).boxed();
            }
        };
        let size = move |rt: &mut Runtime| {
            let index = side.map_or(0, |side| {
                open.with(rt, |open| {
                    open.iter().position(|p| *p == side).map_or(0, |i| i + 1)
                })
            });
            tracks.with(rt, |t| t.cell(index))
        };
        vstack(pane)
            .items_stretch()
            .w(bind(move |rt| size(rt).width))
            .h(bind(move |rt| size(rt).height))
            .shrink(0.0)
            .boxed()
    })
    .flex_row()
    .flex_wrap()
    .gap(GAP)
    .w(bind(move |rt| room.get(rt).width));

    Measured {
        view: vstack(scroll_view(content).flex_1().min_h(0.0))
            .items_stretch()
            .flex_1()
            .min_w(0.0)
            .min_h(0.0),
        size: room,
    }
}

/// Drag to resize the two tracks beside it. Arrow keys nudge (further with
/// Shift); Home, Enter or a double click makes the tracks even again.
fn divider_handle(
    cx: &mut Cx,
    scheme: Signal<theme::Look>,
    weights: [Signal<Vec<f32>>; 2],
    tracks: Signal<Tracks>,
    axis: Axis,
    index: usize,
) -> impl View + use<> {
    let weight = weights[axis as usize];
    // The track lengths when the drag began.
    let grabbed = cx.store(Vec::new());
    let resize = move |cx: &mut Cx, mut sizes: Vec<f32>, delta: f32| {
        shift(&mut sizes, index, delta, axis.floor());
        set(cx, weight, sizes);
    };
    let current = move |cx: &mut Cx| tracks.with_untracked(cx, |t| t.along(axis).to_vec());
    let dragged = move |cx: &mut Cx, total: Vector| {
        let from = grabbed.with(cx, Vec::clone);
        let delta = match axis {
            Axis::Columns => total.x,
            Axis::Rows => total.y,
        };
        resize(cx, from, delta);
    };

    let start = move |rt: &mut Runtime| tracks.with(rt, |t| t.span(axis, index + 1));
    let across = move |rt: &mut Runtime| {
        let other = match axis {
            Axis::Columns => Axis::Rows,
            Axis::Rows => Axis::Columns,
        };
        tracks.with(rt, |t| t.span(other, t.along(other).len()))
    };
    let line = vstack(()).bg(tone(scheme, |p| p.muted)).rounded(1.0);
    let handle = match axis {
        Axis::Columns => hstack(line.w(2.0))
            .items_stretch()
            .justify_center()
            .left(bind(start))
            .top(0.0)
            .w(GAP)
            .h(bind(across))
            .cursor(CursorIcon::ColResize),
        Axis::Rows => vstack(line.h(2.0))
            .items_stretch()
            .justify_center()
            .top(bind(start))
            .left(0.0)
            .h(GAP)
            .w(bind(across))
            .cursor(CursorIcon::RowResize),
    };
    let name = match axis {
        Axis::Columns => "columns",
        Axis::Rows => "rows",
    };
    handle
        .opacity(0.25)
        .hover(|style| style.opacity(1.0))
        .focus_visible(|style| style.opacity(1.0))
        .absolute()
        .role(Role::Separator)
        .focusable(true)
        .label(format!("Resize {name} {} and {}", index + 1, index + 2))
        .value(bind(move |rt| {
            tracks.with(rt, |t| {
                let size = t.along(axis).get(index).copied().unwrap_or_default();
                format!("{:.0}", size.floor())
            })
        }))
        .on_drag_start(move |cx, event| {
            event.stop_propagation();
            let sizes = current(cx);
            grabbed.update(cx, |grabbed| *grabbed = sizes);
            dragged(cx, event.total);
        })
        .on_drag(move |cx, event| {
            event.stop_propagation();
            dragged(cx, event.total);
        })
        .on_double_click(move |cx, _| set(cx, weight, Vec::new()))
        .on_key_down(move |cx, event| {
            let step = if event.modifiers.shift_key {
                BIG_STEP
            } else {
                STEP
            };
            let delta = match (axis, &event.key) {
                (_, Key::Named(NamedKey::Home | NamedKey::Enter)) => None,
                (Axis::Columns, Key::Named(NamedKey::ArrowLeft))
                | (Axis::Rows, Key::Named(NamedKey::ArrowUp)) => Some(-step),
                (Axis::Columns, Key::Named(NamedKey::ArrowRight))
                | (Axis::Rows, Key::Named(NamedKey::ArrowDown)) => Some(step),
                _ => return,
            };
            event.prevent_default();
            event.stop_propagation();
            match delta {
                Some(delta) => {
                    let sizes = current(cx);
                    resize(cx, sizes, delta);
                }
                None => set(cx, weight, Vec::new()),
            }
        })
}

/// A label naming the chat of a pane, so that panes can be told apart.
fn named(chrome: Signal<PaneChrome>, label: fn(&str) -> String) -> impl IntoProp<String> {
    bind(move |rt| chrome.with(rt, |c| label(&c.title)))
}

fn entry_key(entry: &Entry) -> EntryKey {
    entry.key
}

/// A node that was built already, placed where a view is expected.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

fn side_pane(cx: &mut Cx, app: App, pane: PaneRef) -> impl View + use<> {
    let ui = app.ui;
    let id = pane.id;
    let slot = ui.panes.slots[pane.slot];
    let chrome = slot.chrome;
    let place = Place::new(cx, app.scroll.clone(), id, slot.entries);
    let follow = place.follow;
    let field = cx.store(None);
    let attach = Attach::new(cx);

    let list = variable_list(slot.entries, entry_key, ROW_ESTIMATE, {
        let app = app.clone();
        let place = place.clone();
        move |cx, item| {
            let key = item.with_untracked(cx, entry_key);
            place.row(
                key,
                item.with_untracked(cx, |entry| entry.speaker),
                row(cx, app.clone(), id, slot, item),
            )
        }
    })
    .scroll_handle(place.handle())
    .on_scroll({
        let place = place.clone();
        move |cx, _| place.scrolled(cx)
    })
    .flex_1()
    .min_h(0.0);
    let transcript = place.watch(list);

    let promote = app.clone();
    let close = app.clone();
    let header = hstack((
        text(bind(move |rt| chrome.with(rt, |c| c.title.clone())))
            .font_semibold()
            .truncate()
            .flex_1()
            .min_w(0.0),
        button("Main")
            .label(named(chrome, |title| format!("Make {title} main")))
            .bg(tone(ui.scheme, |p| p.raised))
            .shrink(0.0)
            .on_click(move |cx, _| promote.act(cx, |controller| controller.open(id))),
        button("×")
            .label(named(chrome, |title| format!("Close pane {title}")))
            .bg(tone(ui.scheme, |p| p.raised))
            .shrink(0.0)
            .on_click(move |cx, _| close.act(cx, |controller| controller.close_beside(id))),
    ))
    .items_center()
    .gap(6.0)
    .shrink(0.0);

    let jump = chats::jump(ui.scheme, follow, field, move |rt| {
        chrome.with(rt, |c| format!("Jump to latest in {}", c.title))
    });

    vstack((
        header,
        text(bind(move |rt| {
            chrome.with(rt, |c| c.transcript_hint.to_owned())
        }))
        .text_color(tone(ui.scheme, |p| p.muted))
        .shrink(0.0),
        transcript,
        jump,
        sync_warning(app.clone(), chrome),
        unconfirmed(app.clone(), id, chrome),
        composer(app, id, slot, follow, field, attach),
    ))
    .items_stretch()
    .flex_1()
    .min_h(0.0)
    .min_w(0.0)
    .p(8.0)
    .gap(4.0)
    .rounded(8.0)
    .border(1.0)
    .border_color(tone(ui.scheme, |p| p.border))
}

fn row(
    cx: &mut Cx,
    app: App,
    id: ConversationId,
    slot: Slot,
    item: Signal<Entry>,
) -> impl View + use<> {
    let ui = app.ui;
    // The speaker of a row, and whether it has unsent text, never change.
    let (speaker, restorable) =
        item.with_untracked(cx, |entry| (entry.speaker, entry.unsent.is_some()));
    let name = match speaker {
        Speaker::You => "You",
        Speaker::Assistant => "Assistant",
        Speaker::Notice => "Notice",
    };
    let body = if speaker == Speaker::Assistant {
        vstack((
            super::markdown::reply(cx, item, ui.scheme, std::rc::Rc::new(|_, _, _| {})),
            super::file_links::view(cx, app.clone(), item),
        ))
        .items_stretch()
        .boxed()
    } else if speaker == Speaker::You {
        let (body, references) = item.with_untracked(cx, |entry| {
            let (body, refs) = crate::model::split_message(&entry.text);
            (body.to_owned(), refs)
        });
        let links =
            (!references.is_empty()).then(|| chats::mentions::cards(app.clone(), references));
        vstack((text(body).leading(1.4), links))
            .items_stretch()
            .boxed()
    } else {
        text(bind(move |rt| item.with(rt, |entry| entry.text.clone())))
            .leading(1.4)
            .boxed()
    };
    let restore = restorable.then(|| {
        button("Edit and resend")
            .self_start()
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let Some(unsent) = item.with_untracked(cx, |entry| entry.unsent.clone()) else {
                    return;
                };
                // Do not replace something the user is writing.
                if slot.draft.with_untracked(cx, String::is_empty) {
                    app.act(cx, |controller| controller.set_draft_for(id, unsent));
                }
            })
    });
    vstack(
        vstack((
            text(name)
                .text_size(sized(11.0))
                .font_semibold()
                .text_color(tone(ui.scheme, |p| p.muted)),
            body,
            restore,
        ))
        .items_stretch()
        .p(10.0)
        .gap(4.0)
        .rounded(10.0)
        .bg(bind(move |rt| {
            let palette = theme::palette(ui.scheme.get(rt));
            match speaker {
                Speaker::You => palette.own,
                Speaker::Assistant => palette.surface,
                Speaker::Notice => palette.warning,
            }
        })),
    )
    .items_stretch()
    .pb(8.0)
}

fn sync_warning(app: App, chrome: Signal<PaneChrome>) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| chrome.with(rt, |c| c.sync_error.is_some()),
        move |_, failed| {
            if !failed {
                return vstack(()).display_none().boxed();
            }
            text(bind(move |rt| {
                chrome.with(rt, |c| {
                    let error = c.sync_error.as_deref().unwrap_or_default();
                    format!("Not up to date: {error}")
                })
            }))
            .p(6.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}

/// Retry or discard a submission that has no receipt.
fn unconfirmed(app: App, id: ConversationId, chrome: Signal<PaneChrome>) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| chrome.with(rt, |c| c.submission_error.is_some()),
        move |_, failed| {
            if !failed {
                return vstack(()).display_none().boxed();
            }
            let retry = app.clone();
            let discard = app.clone();
            hstack((
                text(bind(move |rt| {
                    chrome.with(rt, |c| {
                        let error = c.submission_error.as_deref().unwrap_or_default();
                        format!("Not confirmed: {error}")
                    })
                }))
                .flex_1()
                .min_w(0.0),
                accented(button("Retry"), ui.scheme)
                    .label(named(chrome, |title| format!("Retry {title}")))
                    .on_click(move |cx, _| {
                        retry.act(cx, |controller| controller.retry_chat(id));
                    }),
                button("Discard")
                    .label(named(chrome, |title| format!("Discard {title}")))
                    .on_click(move |cx, _| {
                        discard.act(cx, |controller| controller.discard_chat(id));
                    }),
            ))
            .items_center()
            .gap(6.0)
            .p(6.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}

fn composer(
    app: App,
    id: ConversationId,
    slot: Slot,
    follow: Signal<bool>,
    field: Store<Option<NodeId>>,
    attach: Attach,
) -> impl View {
    let ui = app.ui;
    let chrome = slot.chrome;
    let send = {
        let app = app.clone();
        move |cx: &mut Cx| {
            // The shortcut works while the button is disabled.
            if chrome.with_untracked(cx, |c| c.can_send) {
                follow.set(cx, true);
                app.act(cx, |controller| controller.send_to(id));
            }
        }
    };
    let enter_sends =
        std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(OsStr::new("ctrl-enter"));
    let submit = send.clone();
    let edit = app.clone();
    // Built again only when attaching has to move the caret to the end.
    let draft = keyed(
        move |rt| attach.generation.get(rt),
        move |cx, generation| {
            let submit = submit.clone();
            let edit = edit.clone();
            let area = text_area(slot.draft, "Message the assistant")
                .configure(move |kind| kind.submit_on_enter(enter_sends))
                .label(named(chrome, |title| format!("Message {title}")))
                .w_full()
                .h(64.0)
                .text_size(sized(14.0))
                .bg(tone(ui.scheme, |p| p.surface))
                .border(1.0)
                .border_color(tone(ui.scheme, |p| p.border))
                .on_input(move |cx, _| {
                    let draft = slot.draft.get(cx);
                    if let Some(controller) = edit.controller.borrow_mut().as_mut() {
                        controller.set_draft_for(id, draft);
                        let ready = controller
                            .model()
                            .conversation(id)
                            .is_some_and(Conversation::can_submit);
                        if chrome.with_untracked(cx, |c| c.can_send != ready) {
                            chrome.update(cx, |c| c.can_send = ready);
                        }
                    }
                })
                .on_submit(move |cx, _| submit(cx));
            let node = cx.build(area);
            field.update(cx, |field| *field = Some(node));
            if generation > 0 {
                cx.request_focus(node);
            }
            Built(node)
        },
    )
    .flex_col()
    .items_stretch()
    .shrink(0.0);
    vstack((
        super::queue::view(
            app.clone(),
            id,
            move |rt| chrome.with(rt, |c| c.title.clone()),
            move |rt| chrome.with(rt, |c| c.queue.clone()),
        ),
        attach::chip_row(app.clone(), id, slot, attach),
        attach::picker(app.clone(), id, slot, attach),
        draft,
        hstack((
            text(bind(move |rt| chrome.with(rt, |c| c.activity.to_owned())))
                .text_size(sized(12.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
            spacer(),
            attach::button_for(&app, slot, attach),
            button("Interrupt")
                .label(named(chrome, |title| format!("Interrupt pane {title}")))
                .bg(tone(ui.scheme, |p| p.raised))
                .disabled(bind(move |rt| !chrome.with(rt, |c| c.can_interrupt)))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| {
                    app.act(cx, |controller: &mut Controller| {
                        controller.interrupt_chat(id);
                    });
                }),
            accented(
                button(bind(move |rt| {
                    let queues = chrome.with(rt, |c| c.queues);
                    if queues { "Queue" } else { "Send" }.to_owned()
                })),
                ui.scheme,
            )
            .label(bind(move |rt| {
                chrome.with(rt, |c| {
                    let action = if c.queues { "Queue for" } else { "Send to" };
                    format!("{action} {}", c.title)
                })
            }))
            .disabled(bind(move |rt| !chrome.with(rt, |c| c.can_send)))
            .on_click(move |cx, _| send(cx)),
        ))
        .items_center()
        .gap(8.0),
    ))
    .items_stretch()
    .gap(6.0)
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn id(number: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(number))
    }

    #[test]
    fn panes_keep_their_slots_as_others_come_and_go() {
        let all: Vec<_> = (0..5).map(id).collect();
        let first = assign(&[], &all);
        assert_eq!(
            first.iter().map(|p| p.slot).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        // Close the second, then bring in a newcomer ahead of the others.
        let rest = [all[0], all[2], all[3], all[4]];
        let closed = assign(&first, &rest);
        assert!(closed.iter().all(|pane| first.contains(pane)));
        let next = assign(&closed, &[id(9), all[4], all[0]]);
        assert_eq!(next.iter().map(|p| p.slot).collect::<Vec<_>>(), [1, 4, 0]);
    }

    #[test]
    fn the_grid_fits_two_to_six_panes_into_the_room() {
        let wide = Size::new(1600.0, 900.0);
        for (panes, across) in [(2, 2), (3, 3), (4, 2), (5, 3), (6, 3)] {
            assert_eq!(columns(panes, wide.width), across);
            let tracks = Tracks::of(panes, wide, &[], &[]);
            let cell = tracks.cell(0);
            assert!(cell.width >= MIN_WIDTH && cell.height >= MIN_HEIGHT);
            assert!(tracks.span(Axis::Columns, across) <= wide.width);
        }
        for panes in 2..=6 {
            assert_eq!(columns(panes, 500.0), 1);
            let tracks = Tracks::of(panes, Size::new(500.0, 600.0), &[], &[]);
            assert_eq!(tracks.cell(0).width, 500.0);
        }
        assert_eq!(columns(6, 700.0), 2);
    }

    #[test]
    fn only_side_by_side_panes_ask_for_width() {
        assert_eq!(row_width(1), 0.0);
        assert_eq!(row_width(2), 688.0);
        assert_eq!(row_width(3), 1036.0);
        assert_eq!(row_width(4), 688.0);
        assert_eq!(row_width(6), 1036.0);
    }

    #[test]
    fn tracks_keep_their_proportions_above_the_floor() {
        assert_eq!(resolve(&[1.0, 3.0], 2, 2000.0, 288.0), [500.0, 1500.0]);
        assert_eq!(resolve(&[1.0, 9.0], 2, 1000.0, 288.0), [288.0, 712.0]);
        // Pinning one track can push another under the floor.
        assert_eq!(
            resolve(&[1.0, 3.0, 6.0], 3, 900.0, 288.0),
            [288.0, 288.0, 324.0]
        );
        // No room for the floor, or weights for another layout: even.
        assert_eq!(resolve(&[1.0, 9.0], 2, 400.0, 288.0), [200.0, 200.0]);
        assert_eq!(resolve(&[1.0, 9.0], 3, 900.0, 288.0), [300.0; 3]);
        assert_eq!(resolve(&[0.0, f32::NAN], 2, 900.0, 288.0), [450.0; 2]);
    }

    #[test]
    fn a_boundary_trades_only_between_its_neighbours() {
        let mut sizes = [400.0, 400.0, 400.0];
        shift(&mut sizes, 0, 50.0, 288.0);
        assert_eq!(sizes, [450.0, 350.0, 400.0]);
        shift(&mut sizes, 0, 1000.0, 288.0);
        assert_eq!(sizes, [512.0, 288.0, 400.0]);
        shift(&mut sizes, 1, -1000.0, 288.0);
        assert_eq!(sizes, [512.0, 288.0, 400.0]);
        shift(&mut sizes, 2, 10.0, 288.0);
        assert_eq!(sizes, [512.0, 288.0, 400.0]);
    }
}
