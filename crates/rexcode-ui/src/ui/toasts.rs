//! Toasts for chats that finish or fail while nobody is watching them.
//!
//! [`Notifications`] decides what to say and is free of views. A turn is only
//! reported if it was first seen running, so history loaded at startup is
//! silent. The same notices ring the [`chimes`].

pub mod chimes;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crownui::prelude::*;
use rexcode_protocol::{CommandId, ConversationId, Outcome};

use self::chimes::{Chime, Player};
use super::theme::preferences::{Alerts, Store};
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

/// How long a chat stays idle before its completion chime, in ticks.
pub const SETTLE_TICKS: u32 = 20;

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
    /// A card can unmount without a leave or blur. Only visible serials hold
    /// the stack, so a removed card cannot keep its replacement alive.
    hovered: Option<u64>,
    focused: Option<u64>,
    serial: u64,
    sound: bool,
    completion_sound: bool,
    /// Ticks left before each finished chat may ring.
    settling: BTreeMap<ConversationId, u32>,
    /// The chime due now.
    ring: Option<Chime>,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            running: BTreeMap::new(),
            queue: Vec::new(),
            hovered: None,
            focused: None,
            serial: 0,
            sound: true,
            completion_sound: true,
            settling: BTreeMap::new(),
            ring: None,
        }
    }
}

impl Notifications {
    fn with(alerts: Alerts) -> Self {
        Self {
            enabled: alerts.notifications,
            sound: alerts.sounds,
            completion_sound: alerts.completion_sound,
            ..Self::default()
        }
    }

    fn alerts(&self) -> Alerts {
        Alerts {
            notifications: self.enabled,
            sounds: self.sound,
            completion_sound: self.completion_sound,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turning notifications off drops the pending ones. Turns are still
    /// followed, so turning them on again does not report old results.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.queue.clear();
            self.settling.clear();
            self.ring = None;
        }
    }

    pub fn sound(&self) -> bool {
        self.sound
    }

    /// Controls every chime. Those not yet played are forgotten.
    pub fn set_sound(&mut self, sound: bool) {
        self.sound = sound;
        if !sound {
            self.settling.clear();
            self.ring = None;
        }
    }

    pub fn completion_sound(&self) -> bool {
        self.completion_sound
    }

    /// Controls the completion chime alone. Failures still ring.
    pub fn set_completion_sound(&mut self, sound: bool) {
        self.completion_sound = sound;
        if !sound {
            self.settling.clear();
            let _ = self.ring.take_if(|chime| *chime == Chime::Done);
        }
    }

    /// The chime to play now, at most once.
    pub fn take_chime(&mut self) -> Option<Chime> {
        self.ring.take()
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
        // A new turn or a send means the chat has not finished after all.
        self.settling.retain(|&chat, _| {
            !hidden(chat)
                && model
                    .conversation(chat)
                    .is_some_and(|c| c.running_turn().is_none() && !c.is_sending())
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
        // A result caught up on after a gap is old news, and stays quiet.
        if self.sound && conversation.watched() {
            match status {
                Status::Failed => self.ring = self.ring.max(Some(Chime::Attention)),
                Status::Completed if self.completion_sound => {
                    self.settling.insert(chat, SETTLE_TICKS);
                }
                Status::Completed => {}
            }
        }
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

    /// Counts down the toasts on screen and the chats settling. Returns whether
    /// any toast expired.
    pub fn tick(&mut self) -> bool {
        let ring = &mut self.ring;
        self.settling.retain(|_, ticks_left| {
            *ticks_left = ticks_left.saturating_sub(1);
            if *ticks_left == 0 {
                *ring = (*ring).max(Some(Chime::Done));
            }
            *ticks_left > 0
        });
        // Zeron pauses the entire stack on hover. Give keyboard users the
        // same time to read. The completion chime still settles independently.
        if self
            .visible()
            .any(|t| self.hovered == Some(t.serial) || self.focused == Some(t.serial))
        {
            return false;
        }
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
    sound: Signal<bool>,
    completion_sound: Signal<bool>,
    player: Rc<RefCell<Player>>,
    store: Rc<Store>,
    /// Why the last change of a switch was not saved.
    unsaved: Signal<String>,
}

impl Hook {
    pub(super) fn new(cx: &mut Cx, store: Store) -> Self {
        // A damaged file means the defaults here too. The appearance panel
        // says so, and it is never overwritten.
        let state = store.load().map_or_else(
            |_| Notifications::default(),
            |saved| Notifications::with(Alerts::of(&saved)),
        );
        Self {
            store: Rc::new(store),
            unsaved: cx.signal(String::new()),
            enabled: cx.signal(state.enabled),
            sound: cx.signal(state.sound),
            completion_sound: cx.signal(state.completion_sound),
            player: Rc::new(RefCell::new(Player::system())),
            shown: cx.signal(Vec::new()),
            state: Rc::new(RefCell::new(state)),
        }
    }

    pub(super) fn observe(&self, cx: &mut Cx, controller: &Controller) {
        self.state
            .borrow_mut()
            .observe(controller.model(), controller.archived());
        self.chime();
        self.publish(cx);
    }

    pub(super) fn tick(&self, cx: &mut Cx) {
        let expired = self.state.borrow_mut().tick();
        self.chime();
        if expired {
            self.publish(cx);
        }
    }

    fn chime(&self) {
        if let Some(chime) = self.state.borrow_mut().take_chime() {
            self.player.borrow_mut().play(chime);
        }
    }

    fn change(&self, cx: &mut Cx, edit: impl FnOnce(&mut Notifications)) {
        let before = self.state.borrow().alerts();
        edit(&mut self.state.borrow_mut());
        let after = self.state.borrow().alerts();
        if before != after {
            let message = match self.store.save_alerts(after) {
                Ok(()) => String::new(),
                Err(error) => format!("Not saved: {error:#}"),
            };
            set(cx, self.unsaved, message);
        }
        self.publish(cx);
    }

    fn publish(&self, cx: &mut Cx) {
        let (shown, enabled, sound, completion_sound) = {
            let state = self.state.borrow();
            (
                self.shown.with_untracked(cx, |cards| {
                    (!state.visible().eq(cards.iter())).then(|| state.visible().cloned().collect())
                }),
                state.enabled(),
                state.sound(),
                state.completion_sound(),
            )
        };
        if let Some(cards) = shown {
            self.shown.set(cx, cards);
        }
        set(cx, self.enabled, enabled);
        set(cx, self.sound, sound);
        set(cx, self.completion_sound, completion_sound);
    }
}

/// The sidebar switches.
pub(super) fn switch(app: App, search: super::theme::controls::search::Search) -> impl View {
    let (hook, scheme) = (app.toasts, app.ui.scheme);
    let unsaved = hook.unsaved;
    let toggle = |name: &'static str, shown: Signal<bool>, flip: fn(&mut Notifications)| {
        let hook = hook.clone();
        button(bind(move |rt| {
            let state = if shown.get(rt) { "on" } else { "off" };
            format!("{name}: {state}")
        }))
        .bg(tone(scheme, |p| p.raised))
        .shrink(0.0)
        .on_click(move |cx, _| {
            hook.change(cx, flip);
            // Turning anything off also drops what the worker has not played.
            let state = hook.state.borrow();
            if !(state.enabled() && state.sound() && state.completion_sound()) {
                hook.player.borrow().silence();
            }
        })
    };
    vstack((
        search.target(
            "Notifications",
            "alerts",
            toggle("Notifications", hook.enabled, |state| {
                state.set_enabled(!state.enabled());
            }),
        ),
        search.target(
            "Sounds",
            "notifications chimes",
            toggle("Sounds", hook.sound, |state| {
                state.set_sound(!state.sound());
            }),
        ),
        search.target(
            "Completion sound",
            "notifications sounds task completed chime",
            toggle("Completion sound", hook.completion_sound, |state| {
                state.set_completion_sound(!state.completion_sound());
            }),
        ),
        keyed(
            move |rt| unsaved.get(rt),
            move |_, message: String| {
                if message.is_empty() {
                    return vstack(()).display_none().boxed();
                }
                text(message)
                    .text_size(sized(11.0))
                    .text_color(tone(scheme, |p| p.on_warning))
                    .boxed()
            },
        )
        .flex_col()
        .items_stretch(),
    ))
    .items_stretch()
    .gap(4.0)
    .shrink(0.0)
}

/// The stack in the bottom right corner, above everything else. It takes no
/// room in the layout and lets the pointer through around the cards.
pub(super) fn view(app: App) -> impl View {
    let shown = app.toasts.shown;
    vstack(
        for_each(shown, key, move |cx, item| card(cx, app.clone(), item))
            .w_full()
            .max_w(340.0)
            .flex_col()
            .items_stretch()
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

fn hold_focus<T: Listeners>(control: T, hook: &Hook, serial: u64) -> T {
    let focus = hook.state.clone();
    let blur = focus.clone();
    control
        .on_focus(move |_, _| focus.borrow_mut().focused = Some(serial))
        .on_blur(move |_, _| {
            let _ = blur.borrow_mut().focused.take_if(|id| *id == serial);
        })
}

fn card(cx: &mut Cx, app: App, item: Signal<Toast>) -> impl View + use<> {
    let scheme = app.ui.scheme;
    let serial = item.with_untracked(cx, key);
    let status = item.with_untracked(cx, |t| t.status);
    let over = cx.signal(false);
    let enter = app.toasts.state.clone();
    let leave = enter.clone();
    let dismiss = app.toasts.clone();
    let view = hold_focus(button("View"), &app.toasts, serial)
        .label(bind(move |rt| {
            item.with(rt, |t| format!("View {}", t.title))
        }))
        .h(28.0)
        .px(10.0)
        .py(0.0)
        .rounded(6.0)
        .font_medium()
        .text_size(sized(12.0))
        .shrink(0.0)
        .bg(tone(scheme, |p| p.raised))
        .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.25)))
        .active(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.35)))
        .on_click(move |cx, _| {
            let chat = item.with_untracked(cx, |t| t.chat);
            app.toasts.change(cx, |state| state.dismiss(serial));
            app.act(cx, |controller| controller.open(chat));
        });

    let close = hstack(icon(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="m4 4 8 8m0-8-8 8" stroke="#000" stroke-width="1.5" stroke-linecap="round"/></svg>"##,
        tone(scheme, |p| p.muted),
    ).size(14.0))
        .role(Role::Button)
        .label(bind(move |rt| {
            item.with(rt, |t| format!("Dismiss notification for {}", t.title))
        }))
        .focusable(true)
        .cursor(CursorIcon::Pointer)
        .size(22.0)
        .rounded(4.0)
        .mt(-4.0)
        .items_center()
        .justify_center()
        .shrink(0.0)
        .opacity(bind(move |rt| if over.get(rt) { 1.0 } else { 0.0 }))
        .focus_visible(|s| s.opacity(1.0))
        .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.14)))
        .active(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.24)));
    let close = hold_focus(close, &dismiss, serial)
        .on_click(move |cx, _| dismiss.change(cx, |state| state.dismiss(serial)));

    let symbol = match status {
        Status::Completed => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="#000" fill="none" stroke-width="1.35"><circle cx="8" cy="8" r="6.5"/><path d="m5 8 2 2 4-4" stroke-linejoin="round" stroke-linecap="round"/></svg>"##
        }
        Status::Failed => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke="#000" fill="none" stroke-width="1.35" stroke-linecap="round"><path d="M6.7 2.8q1.3-2.4 2.6 0l5 9q1 2-1.4 2H3.1q-2.4 0-1.4-2Zm1.3 3v3m0 2v.1"/></svg>"##
        }
    };
    let ink = bind(move |rt| {
        let look = scheme.get(rt);
        match status {
            Status::Failed => super::theme::palette(look).on_warning,
            Status::Completed if look.scheme == ColorScheme::Dark => rgb(0x91dab5),
            Status::Completed => rgb(0x03754f),
        }
    });
    hstack((
        icon(symbol, ink).size(16.0).mt(1.0).shrink(0.0),
        vstack((
            text(bind(move |rt| item.with(rt, |t| t.title.clone())))
                .text_size(sized(13.0))
                .font_medium()
                .line_clamp(2),
            text(bind(move |rt| item.with(rt, |t| t.detail.clone())))
                .text_color(tone(scheme, |p| p.muted))
                .text_size(sized(12.0))
                .line_clamp(3),
            hstack(view).pt(8.0),
        ))
        .items_stretch()
        .gap(2.0)
        .flex_1()
        .min_w(0.0),
        close,
    ))
    .role(Role::Group)
    .label(bind(move |rt| {
        item.with(rt, |t| format!("{}: {}", t.title, t.detail))
    }))
    .items_start()
    .gap(12.0)
    .pl(16.0)
    .pr(8.0)
    .py(12.0)
    .rounded(12.0)
    .border(1.0)
    .border_color(tone(scheme, |p| p.border))
    .bg(bind(move |rt| match scheme.get(rt).scheme {
        ColorScheme::Dark => rgb(0x1b1b1e),
        _ => rgb(0xfcfcfd),
    }))
    .shadow(Shadow::new(
        Color::new(0.0, 0.0, 0.0, 0.2),
        32.0,
        Vector::new(0.0, 12.0),
    ))
    .text_color(tone(scheme, |p| p.text))
    .pointer_events_auto()
    .on_pointer_enter(move |cx, _| {
        enter.borrow_mut().hovered = Some(serial);
        over.set(cx, true);
    })
    .on_pointer_leave(move |cx, _| {
        let _ = leave.borrow_mut().hovered.take_if(|id| *id == serial);
        over.set(cx, false);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU128;

    #[test]
    fn reading_one_card_holds_the_stack_but_not_the_chime() {
        let mut notices = Notifications::default();
        let chat = ConversationId::new(NonZeroU128::MIN);
        notices.settling.insert(chat, 1);
        for (serial, id) in [(1, NonZeroU128::MIN), (2, NonZeroU128::MAX)] {
            notices.queue.push(Queued {
                ticks_left: 1,
                toast: Toast {
                    serial,
                    chat: ConversationId::new(id),
                    status: Status::Completed,
                    title: "Build".into(),
                    detail: "Finished".into(),
                },
            });
        }
        notices.hovered = Some(1);
        assert!(!notices.tick());
        assert_eq!(notices.take_chime(), Some(Chime::Done));
        notices.focused = Some(2);
        notices.dismiss(1);
        assert!(!notices.tick());
        notices.focused = None;
        // No pointer leave was delivered for the card that unmounted.
        assert!(notices.tick());
        assert_eq!(notices.visible().count(), 0);
    }
}
