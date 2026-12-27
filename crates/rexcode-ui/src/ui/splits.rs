//! Chats side by side: the selected chat, shown by [`chats`], and up to five
//! more in panes of their own, all fed by the one controller.
//!
//! Each side pane borrows one of a fixed set of signal slots for as long as it
//! is open, so that a streamed delta touches only the last row of one pane.

use std::ffi::OsStr;

use crownui::ext::NodeId;
use crownui::prelude::*;
use rexcode_protocol::{ConversationId, Message};

use super::theme::{self, tone};
use super::{App, accented, chats, set};
use crate::Controller;
use crate::model::{Conversation, MAX_PANES, Model};
use crate::present::{Entry, EntryKey, PaneChrome, Speaker, transcript_changes};

const SLOTS: usize = MAX_PANES - 1;
const GAP: f32 = 8.0;
/// Panes narrower or shorter than this wrap onto more rows, which scroll.
const MIN_WIDTH: f32 = 340.0;
const MIN_HEIGHT: f32 = 380.0;
const ROW_ESTIMATE: f32 = 72.0;
/// Scrolled this close to the end, a transcript follows new text.
const FOLLOW_SLACK: f32 = 32.0;

/// An open side pane and the slot holding what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PaneRef {
    id: ConversationId,
    slot: usize,
}

#[derive(Clone, Copy)]
struct Slot {
    entries: Signal<Vec<Entry>>,
    draft: Signal<String>,
    chrome: Signal<PaneChrome>,
}

#[derive(Clone, Copy)]
pub(super) struct Panes {
    /// The side panes in the order shown.
    open: Signal<Vec<PaneRef>>,
    slots: [Slot; SLOTS],
}

impl Panes {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            open: cx.signal(Vec::new()),
            slots: std::array::from_fn(|_| Slot {
                entries: cx.signal(Vec::new()),
                draft: cx.signal(String::new()),
                chrome: cx.signal(PaneChrome::default()),
            }),
        }
    }

    /// Whether a side pane for `id` can be added.
    pub(super) fn accepts(self, runtime: &mut Runtime, id: ConversationId) -> bool {
        self.open.with(runtime, |open| {
            open.len() < SLOTS && open.iter().all(|pane| pane.id != id)
        })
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

/// Brings the side panes up to date with the model.
pub(super) fn publish(cx: &mut Cx, panes: Panes, model: &Model) {
    let previous = panes.open.with_untracked(cx, Vec::clone);
    let next = assign(&previous, model.beside());
    for pane in &next {
        let Some(chat) = model.conversation(pane.id) else {
            continue;
        };
        let slot = panes.slots[pane.slot];
        let changes = slot
            .entries
            .with_untracked(cx, |shown| transcript_changes(shown, chat));
        if let Some((keep, added)) = changes {
            slot.entries.update(cx, |shown| {
                shown.truncate(keep);
                shown.extend(added);
            });
        }
        set(cx, slot.draft, chat.draft().to_owned());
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
        set(cx, panes.slots[slot].entries, Vec::new());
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
                last.text.clone_from(&tail.text);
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
    primary: Signal<Vec<Entry>>,
    model: &Model,
    streamed: &[ConversationId],
) -> bool {
    streamed.iter().all(|&id| {
        let entries = if model.selected() == Some(id) {
            Some(primary)
        } else {
            panes.open.with_untracked(cx, |open| {
                let pane = open.iter().find(|pane| pane.id == id)?;
                Some(panes.slots[pane.slot].entries)
            })
        };
        // A chat that is not shown has nothing to redraw.
        let Some(entries) = entries else { return true };
        model
            .conversation(id)
            .and_then(Conversation::tail)
            .is_some_and(|tail| patch(cx, entries, tail))
    })
}

fn columns(panes: usize, width: f32) -> usize {
    let preferred: usize = match panes {
        0 | 1 => 1,
        2 => 2,
        3 => 3,
        4 => 2,
        _ => 3,
    };
    let fit = ((width + GAP) / (MIN_WIDTH + GAP)).floor().max(1.0) as usize;
    preferred.min(fit)
}

/// The size of each of `panes` equal cells in `room`.
fn cell_size(panes: usize, room: Size) -> Size {
    // Not laid out yet.
    if room.width <= 0.0 || room.height <= 0.0 {
        return Size::new(MIN_WIDTH, MIN_HEIGHT);
    }
    let across = columns(panes, room.width);
    let down = panes.div_ceil(across).max(1);
    let share = |length: f32, count: usize| (length - GAP * (count - 1) as f32) / count as f32;
    Size::new(
        share(room.width, across).floor(),
        share(room.height, down).floor().max(MIN_HEIGHT),
    )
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cell {
    /// The selected chat. It stays mounted while side panes come and go.
    Primary,
    Side(PaneRef),
}

fn cell_key(cell: &Cell) -> Option<PaneRef> {
    match cell {
        Cell::Primary => None,
        Cell::Side(pane) => Some(*pane),
    }
}

fn grid(cx: &mut Cx, app: App) -> impl View + use<> {
    let open = app.ui.panes.open;
    let room = cx.signal(Size::ZERO);
    let cells = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let next: Vec<Cell> = open.with(runtime, |open| {
            std::iter::once(Cell::Primary)
                .chain(open.iter().map(|&pane| Cell::Side(pane)))
                .collect()
        });
        set(runtime, cells, next);
    });
    let size = move |rt: &mut Runtime| {
        let panes = open.with(rt, Vec::len) + 1;
        cell_size(panes, room.get(rt))
    };
    let content = for_each(cells, cell_key, move |cx, item| {
        let pane = match item.with_untracked(cx, |cell| *cell) {
            Cell::Primary => chats::view(app.clone()).boxed(),
            Cell::Side(pane) => side_pane(cx, app.clone(), pane).boxed(),
        };
        vstack(pane)
            .items_stretch()
            .w(bind(move |rt| size(rt).width))
            .h(bind(move |rt| size(rt).height))
            .shrink(0.0)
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

/// A label naming the chat of a pane, so that panes can be told apart.
fn named(chrome: Signal<PaneChrome>, label: fn(&str) -> String) -> impl IntoProp<String> {
    bind(move |rt| chrome.with(rt, |c| label(&c.title)))
}

fn entry_key(entry: &Entry) -> EntryKey {
    entry.key
}

fn at_end(runtime: &Runtime, handle: ScrollHandle) -> bool {
    let offset = handle.offset().with_untracked(runtime, |offset| offset.y);
    let viewport = handle.size().with_untracked(runtime, |size| size.height);
    let content = handle
        .content_size()
        .with_untracked(runtime, |size| size.height);
    offset + viewport >= content - FOLLOW_SLACK
}

fn side_pane(cx: &mut Cx, app: App, pane: PaneRef) -> impl View + use<> {
    let ui = app.ui;
    let id = pane.id;
    let slot = ui.panes.slots[pane.slot];
    let chrome = slot.chrome;
    let handle = ScrollHandle::new(cx);
    let follow = cx.signal(true);
    cx.effect(move |runtime| {
        let content = handle.content_size().get(runtime);
        let viewport = handle.size().get(runtime);
        if content.height > viewport.height && follow.get(runtime) {
            handle.scroll_to_offset(runtime, Vector::new(0.0, content.height));
        }
    });

    let transcript = variable_list(slot.entries, entry_key, ROW_ESTIMATE, {
        let app = app.clone();
        move |cx, item| row(cx, app.clone(), id, slot, item)
    })
    .scroll_handle(handle)
    .on_scroll(move |cx, _| {
        let end = at_end(cx, handle);
        set(cx, follow, end);
    })
    .flex_1()
    .min_h(0.0);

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

    let jump = show(
        bind(move |rt| !follow.get(rt)),
        move || {
            button("Jump to latest")
                .label(named(chrome, |title| format!("Jump to latest in {title}")))
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| follow.set(cx, true))
        },
        || vstack(()).display_none(),
    )
    .shrink(0.0);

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
        composer(app, id, slot, follow),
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
        super::markdown::reply(cx, item, ui.scheme, std::rc::Rc::new(|_, _, _| {})).boxed()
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
                .text_size(11.0)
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

fn composer(app: App, id: ConversationId, slot: Slot, follow: Signal<bool>) -> impl View {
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
    vstack((
        text_area(slot.draft, "Message the assistant")
            .configure(move |kind| kind.submit_on_enter(enter_sends))
            .label(named(chrome, |title| format!("Message {title}")))
            .w_full()
            .h(64.0)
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
                        .is_some_and(Conversation::can_send);
                    if chrome.with_untracked(cx, |c| c.can_send != ready) {
                        chrome.update(cx, |c| c.can_send = ready);
                    }
                }
            })
            .on_submit(move |cx, _| submit(cx)),
        hstack((
            text(bind(move |rt| chrome.with(rt, |c| c.activity.to_owned())))
                .text_size(12.0)
                .text_color(tone(ui.scheme, |p| p.muted)),
            spacer(),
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
            accented(button("Send"), ui.scheme)
                .label(named(chrome, |title| format!("Send to {title}")))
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
            let cell = cell_size(panes, wide);
            assert!(cell.width >= MIN_WIDTH && cell.height >= MIN_HEIGHT);
            assert!(cell.width * across as f32 + GAP * (across - 1) as f32 <= wide.width);
        }
        for panes in 2..=6 {
            assert_eq!(columns(panes, 500.0), 1);
            assert_eq!(cell_size(panes, Size::new(500.0, 600.0)).width, 500.0);
        }
        assert_eq!(columns(6, 700.0), 2);
    }
}
