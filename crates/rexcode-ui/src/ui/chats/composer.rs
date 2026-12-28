//! The draft of the selected chat and the actions on it.
//!
//! The draft takes the keyboard when it is built, which is when a chat comes
//! into view; streamed text never rebuilds it, so never takes focus. Ctrl+L or
//! a press on the composer's blank room brings the keyboard back.

use std::ffi::OsStr;

use crownui::ext::{Key, Keybind, Modifiers, NodeId};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::super::theme::tone;
use super::super::{App, accented};
use super::{elapsed, mentions};
use crate::Controller;

/// Gives the draft the keyboard from anywhere on the chat screen.
const FOCUS: Keybind = Keybind {
    key: Key::Character('l'),
    modifiers: Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    },
};

/// `shown` is told the node of the draft, so that others can focus it.
pub(super) fn composer(
    app: App,
    id: ConversationId,
    follow: Signal<bool>,
    shown: Store<Option<NodeId>>,
) -> impl View {
    component(move |cx| {
        // Built ahead of its container, which needs the node to focus it.
        let field = cx.build(draft(app.clone(), follow));
        shown.update(cx, |shown| *shown = Some(field));
        cx.request_focus(field);
        vstack((
            mentions::chips(app.clone(), id, field),
            Built(field),
            mentions::picker(app.clone(), id, field),
            actions(app, follow),
        ))
        .role(Role::Group)
        .label("Composer")
        .items_stretch()
        .gap(8.0)
        .px(20.0)
        .pt(8.0)
        .pb(16.0)
        .shrink(0.0)
        // Not a Tab stop: the click and shortcut only hand on to the draft.
        .focusable(false)
        .shortcut(FOCUS)
        .on_click(move |cx, _| cx.request_focus(field))
    })
}

/// A node that was built already, placed where a view is expected.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

fn enter_sends() -> bool {
    std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(OsStr::new("ctrl-enter"))
}

fn send(cx: &mut Cx, app: &App, follow: Signal<bool>) {
    // The shortcut works while the button is disabled.
    if app.ui.chrome.with_untracked(cx, |c| c.can_send) {
        follow.set(cx, true);
        app.act(cx, Controller::send);
    }
}

fn draft(app: App, follow: Signal<bool>) -> impl View {
    let ui = app.ui;
    let edit = app.clone();
    let enter_sends = enter_sends();
    text_area(ui.draft, "Message the assistant")
        .configure(move |kind| kind.submit_on_enter(enter_sends))
        .label("Message")
        .w_full()
        .h(96.0)
        .bg(tone(ui.scheme, |p| p.surface))
        .border(1.0)
        .border_color(tone(ui.scheme, |p| p.border))
        .on_input(move |cx, _| {
            let draft = ui.draft.get(cx);
            if let Some(controller) = edit.controller.borrow_mut().as_mut() {
                controller.set_draft(draft);
                let model = controller.model();
                let ready = model
                    .selected()
                    .and_then(|id| model.conversation(id))
                    .is_some_and(|c| c.can_send());
                if ui.chrome.with_untracked(cx, |c| c.can_send != ready) {
                    ui.chrome.update(cx, |c| c.can_send = ready);
                }
            }
        })
        .on_submit(move |cx, _| send(cx, &app, follow))
        // A press in the text has focused it already, without a focus ring.
        .on_click(|_, event| event.stop_propagation())
}

/// The status line and buttons. Each button keeps its click to itself, so that
/// using it does not also move the keyboard to the draft.
fn actions(app: App, follow: Signal<bool>) -> impl View {
    let ui = app.ui;
    let enter_sends = enter_sends();
    let transfer = app.clone();
    let interrupt = app.clone();
    hstack((
        text(bind(move |rt| {
            let running = ui.elapsed.get(rt);
            ui.chrome.with(rt, |c| {
                if c.activity.is_empty() {
                    if enter_sends {
                        "Shift+Enter for a new line · Ctrl+L to focus"
                    } else {
                        "Ctrl+Enter sends · Ctrl+L to focus"
                    }
                    .to_owned()
                } else {
                    match running {
                        Some(seconds) if !c.sending => {
                            format!("{} {}", c.activity, elapsed(seconds))
                        }
                        _ => c.activity.to_owned(),
                    }
                }
            })
        }))
        .text_size(12.0)
        .text_color(tone(ui.scheme, |p| p.muted))
        .truncate()
        .min_w(0.0),
        spacer(),
        keyed(
            move |rt| ui.chrome.with(rt, |c| c.lifted),
            move |_, lifted| {
                let transfer = transfer.clone();
                button(if lifted { "Insert draft" } else { "Move draft" })
                    .bg(tone(ui.scheme, |p| p.raised))
                    .disabled(bind(move |rt| {
                        ui.chrome.with(rt, |c| c.sending)
                            || (!lifted
                                && ui.chrome.with(rt, |c| c.attached.is_empty())
                                && ui.draft.with(rt, |d| d.trim().is_empty()))
                    }))
                    .when_disabled(|style| style.opacity(0.45))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        transfer.act(cx, Controller::move_draft);
                    })
            },
        ),
        button("Interrupt")
            .bg(tone(ui.scheme, |p| p.raised))
            .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_interrupt)))
            .when_disabled(|style| style.opacity(0.45))
            .on_click(move |cx, event| {
                event.stop_propagation();
                interrupt.act(cx, Controller::interrupt);
            }),
        accented(button("Send"), ui.scheme)
            .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_send)))
            .on_click(move |cx, event| {
                event.stop_propagation();
                send(cx, &app, follow);
            }),
    ))
    .items_center()
    .gap(8.0)
}
