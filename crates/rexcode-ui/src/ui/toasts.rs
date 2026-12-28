//! Toasts for chats that finish or fail while nobody is watching them.
//!
//! [`Notifications`] decides what to say and is free of views. A turn is only
//! reported if it was first seen running, so history loaded at startup is
//! silent.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crownui::prelude::*;
use rexcode_protocol::{CommandId, ConversationId, Outcome};

use super::theme::tone;
use super::theme::typography::sized;
use super::{App, set};
use crate::Controller;
use crate::model::{Conversation, Model, Screen};

/// The most toasts on screen. Later ones wait their turn.
pub const MAX_VISIBLE: usize = 4;
/// The most toasts kept. The oldest waiting one is dropped first.
pub const MAX_QUEUED: usize = 16;
/// Time on screen, in ticks of 100 ms. Failures stay longer.
pub const COMPLETED_TICKS: u32 = 80;
pub const FAILED_TICKS: u32 = 150;

/// The longest failure message shown, in characters.
const MAX_DETAIL: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Completed,
    /// The turn failed, or its outcome is unknown.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    /// Unique, so that an old dismissal cannot remove a newer toast.
    pub serial: u64,
    pub chat: ConversationId,
    pub status: Status,
    pub title: String,
    pub detail: String,
}

#[derive(Debug)]
struct Queued {
    toast: Toast,
    ticks_left: u32,
}

#[derive(Debug)]
pub struct Notifications {
    enabled: bool,
    /// The turn last seen running in each busy chat.
    running: BTreeMap<ConversationId, CommandId>,
    queue: Vec<Queued>,
    serial: u64,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            running: BTreeMap::new(),
            queue: Vec::new(),
            serial: 0,
        }
    }
}

impl Notifications {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turning notifications off drops the pending ones. Turns are still
    /// followed, so turning them on again does not report old results.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.queue.clear();
        }
    }

    /// Queues a toast for each unwatched turn that ended since the last call,
    /// and drops those whose chat is now watched, archived or gone.
    pub fn observe(&mut self, model: &Model, archived: &BTreeSet<ConversationId>) {
        let hidden = |id: ConversationId| {
            let watched = model.screen == Screen::Chats
                && (model.selected() == Some(id) || model.beside().contains(&id));
            watched || archived.contains(&id)
        };
        self.queue.retain(|queued| {
            let chat = queued.toast.chat;
            model.conversation(chat).is_some() && !hidden(chat)
        });
        for &id in model.conversation_ids() {
            let Some(conversation) = model.conversation(id) else {
                continue;
            };
            if let Some(turn) = conversation.running_turn() {
                self.running.insert(id, turn);
            } else if let Some(turn) = self.running.remove(&id)
                && self.enabled
                && !hidden(id)
            {
                self.push(id, conversation, turn);
            }
        }
    }

    fn push(&mut self, chat: ConversationId, conversation: &Conversation, turn: CommandId) {
        let Some(outcome) = conversation.turn_outcome(turn) else {
            return;
        };
        let (status, detail) = match outcome {
            Outcome::Succeeded => (Status::Completed, "Finished".to_owned()),
            // Somebody asked for this; it is not news.
            Outcome::Cancelled => return,
            Outcome::Failed(failure) => (
                Status::Failed,
                format!("Failed: {}", clipped(&failure.message)),
            ),
            Outcome::Unresolved { .. } => (
                Status::Failed,
                "Outcome unknown. Check the chat.".to_owned(),
            ),
        };
        self.serial = self.serial.wrapping_add(1);
        // One toast per chat: the latest result replaces an earlier one.
        self.queue.retain(|queued| queued.toast.chat != chat);
        if self.queue.len() >= MAX_QUEUED {
            self.queue.remove(MAX_VISIBLE);
        }
        self.queue.push(Queued {
            ticks_left: match status {
                Status::Completed => COMPLETED_TICKS,
                Status::Failed => FAILED_TICKS,
            },
            toast: Toast {
                serial: self.serial,
                chat,
                status,
                title: conversation.title().unwrap_or("Untitled chat").to_owned(),
                detail,
            },
        });
    }

    /// Counts down the toasts on screen. Returns whether any expired.
    pub fn tick(&mut self) -> bool {
        let before = self.queue.len();
        for queued in self.queue.iter_mut().take(MAX_VISIBLE) {
            queued.ticks_left = queued.ticks_left.saturating_sub(1);
        }
        self.queue.retain(|queued| queued.ticks_left > 0);
        before != self.queue.len()
    }

    pub fn dismiss(&mut self, serial: u64) {
        self.queue.retain(|queued| queued.toast.serial != serial);
    }

    /// The toasts to show, oldest first.
    pub fn visible(&self) -> impl Iterator<Item = &Toast> {
        self.queue
            .iter()
            .take(MAX_VISIBLE)
            .map(|queued| &queued.toast)
    }
}

fn clipped(message: &str) -> String {
    match message.char_indices().nth(MAX_DETAIL) {
        Some((end, _)) => format!("{}…", &message[..end]),
        None => message.to_owned(),
    }
}

/// [`Notifications`] and the signals its views read.
#[derive(Clone)]
pub(super) struct Hook {
    state: Rc<RefCell<Notifications>>,
    shown: Signal<Vec<Toast>>,
    enabled: Signal<bool>,
}

impl Hook {
    pub(super) fn new(cx: &mut Cx) -> Self {
        let state = Notifications::default();
        Self {
            enabled: cx.signal(state.enabled),
            shown: cx.signal(Vec::new()),
            state: Rc::new(RefCell::new(state)),
        }
    }

    pub(super) fn observe(&self, cx: &mut Cx, controller: &Controller) {
        self.state
            .borrow_mut()
            .observe(controller.model(), controller.archived());
        self.publish(cx);
    }

    pub(super) fn tick(&self, cx: &mut Cx) {
        let expired = self.state.borrow_mut().tick();
        if expired {
            self.publish(cx);
        }
    }

    fn change(&self, cx: &mut Cx, edit: impl FnOnce(&mut Notifications)) {
        edit(&mut self.state.borrow_mut());
        self.publish(cx);
    }

    fn publish(&self, cx: &mut Cx) {
        let (shown, enabled) = {
            let state = self.state.borrow();
            (state.visible().cloned().collect(), state.enabled())
        };
        set(cx, self.shown, shown);
        set(cx, self.enabled, enabled);
    }
}

/// The sidebar switch.
pub(super) fn switch(app: App) -> impl View {
    let (hook, scheme) = (app.toasts, app.ui.scheme);
    let enabled = hook.enabled;
    button(bind(move |rt| {
        if enabled.get(rt) {
            "Notifications: on".to_owned()
        } else {
            "Notifications: off".to_owned()
        }
    }))
    .bg(tone(scheme, |p| p.raised))
    .shrink(0.0)
    .on_click(move |cx, _| {
        hook.change(cx, |state| state.set_enabled(!state.enabled()));
    })
}

/// The stack in the bottom right corner, above everything else. It takes no
/// room in the layout and lets the pointer through around the cards.
pub(super) fn view(app: App) -> impl View {
    let shown = app.toasts.shown;
    vstack(
        for_each(shown, key, move |_, item| card(app.clone(), item))
            .flex_col()
            .items_end()
            .gap(8.0),
    )
    .absolute()
    .inset(0.0)
    .items_end()
    .justify_end()
    .p(16.0)
    .pointer_events_none()
    .top_layer()
}

fn key(toast: &Toast) -> u64 {
    toast.serial
}

fn card(app: App, item: Signal<Toast>) -> impl View {
    let scheme = app.ui.scheme;
    let dismiss = app.toasts.clone();
    hstack((
        vstack((
            text(bind(move |rt| item.with(rt, |t| t.title.clone())))
                .font_semibold()
                .truncate(),
            text(bind(move |rt| item.with(rt, |t| t.detail.clone())))
                .text_size(sized(11.0))
                .line_clamp(3),
        ))
        .items_stretch()
        .gap(2.0)
        .flex_1()
        .min_w(0.0),
        button("View")
            .label(bind(move |rt| {
                item.with(rt, |t| format!("View {}", t.title))
            }))
            .shrink(0.0)
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let (serial, chat) = item.with_untracked(cx, |t| (t.serial, t.chat));
                app.toasts.change(cx, |state| state.dismiss(serial));
                app.act(cx, |controller| controller.open(chat));
            }),
        button("×")
            .label(bind(move |rt| {
                item.with(rt, |t| format!("Dismiss notification for {}", t.title))
            }))
            .shrink(0.0)
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let serial = item.with_untracked(cx, key);
                dismiss.change(cx, |state| state.dismiss(serial));
            }),
    ))
    .label(bind(move |rt| {
        item.with(rt, |t| format!("{}: {}", t.title, t.detail))
    }))
    .items_center()
    .gap(8.0)
    .w(340.0)
    .p(10.0)
    .rounded(8.0)
    .border(1.0)
    .border_color(bind(move |rt| {
        let palette = super::theme::palette(scheme.get(rt));
        match item.with(rt, |t| t.status) {
            Status::Completed => palette.border,
            Status::Failed => palette.on_warning,
        }
    }))
    .bg(tone(scheme, |p| p.surface))
    .text_color(tone(scheme, |p| p.text))
    .pointer_events_auto()
}
