//! The running tray: every working chat, with a jump to it and an interrupt.
//! It opens from the header and stays open until folded.

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::dashboard::activity;
use super::theme::tone;
use super::theme::typography::sized;
use super::{App, Signals};

use crate::model::Model;
use crate::present::ChatItem;

/// The list scrolls beyond this height.
const MAX_HEIGHT: f32 = 216.0;

/// One working chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunningChat {
    pub(super) id: ConversationId,
    title: String,
    can_interrupt: bool,
    /// A command for this chat has no receipt. Opening it offers a retry.
    unconfirmed: bool,
}

/// The chats with a running turn, in sidebar order.
pub(super) fn collect(model: &Model, chats: &[ChatItem]) -> Vec<RunningChat> {
    chats
        .iter()
        .filter_map(|chat| {
            let conversation = model.conversation(chat.id)?;
            conversation.running_turn()?;
            Some(RunningChat {
                id: chat.id,
                title: chat.title.clone(),
                can_interrupt: conversation.can_interrupt(),
                unconfirmed: conversation.submission_error().is_some(),
            })
        })
        .collect()
}

/// The header button. It is absent while nothing runs and the tray is folded.
pub(super) fn toggle(ui: Signals) -> impl View {
    show(
        bind(move |rt| {
            let open = ui.running_open.get(rt);
            ui.running.with(rt, |rows| open || !rows.is_empty())
        }),
        move || {
            button(bind(move |rt| {
                format!("Running ({})", ui.running.with(rt, Vec::len))
            }))
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| ui.running_open.update(cx, |open| *open = !*open))
        },
        || vstack(()).display_none(),
    )
    .shrink(0.0)
}

/// The list under the header, while open.
pub(super) fn panel(app: App) -> impl View {
    let ui = app.ui;
    show(
        ui.running_open,
        move || list(app.clone()),
        || vstack(()).display_none(),
    )
    .shrink(0.0)
}

fn list(app: App) -> impl View {
    let ui = app.ui;
    vstack((
        show(
            bind(move |rt| ui.running.with(rt, Vec::is_empty)),
            move || text("Nothing is running").text_color(tone(ui.scheme, |p| p.muted)),
            || vstack(()).display_none(),
        ),
        scroll_view(
            for_each(ui.running, key, move |_, item| row(app.clone(), item))
                .flex_col()
                .items_stretch()
                .gap(4.0),
        )
        .max_h(MAX_HEIGHT),
    ))
    .items_stretch()
    .mx(20.0)
    .mb(8.0)
    .p(8.0)
    .rounded(8.0)
    .border(1.0)
    .border_color(tone(ui.scheme, |p| p.border))
    .bg(tone(ui.scheme, |p| p.surface))
}

fn key(chat: &RunningChat) -> ConversationId {
    chat.id
}

/// A working chat, and on request what its current turn has done so far.
fn row(app: App, item: Signal<RunningChat>) -> impl View {
    component(move |cx| {
        let expanded = cx.signal(false);
        let detail = app.clone();
        vstack((
            controls(app, item, expanded),
            keyed(
                move |rt| expanded.get(rt).then(|| item.with(rt, key)),
                move |_, id| match id {
                    Some(id) => activity::current(detail.clone(), id).boxed(),
                    None => vstack(()).display_none().boxed(),
                },
            )
            .flex_col()
            .items_stretch(),
        ))
        .items_stretch()
        .gap(4.0)
    })
}

fn controls(app: App, item: Signal<RunningChat>, expanded: Signal<bool>) -> impl View {
    let ui = app.ui;
    let jump = app.clone();
    hstack((
        button(bind(move |rt| item.with(rt, |chat| chat.title.clone())))
            .label(bind(move |rt| {
                item.with(rt, |chat| format!("Open {}", chat.title))
            }))
            .justify_start()
            .truncate()
            .flex_1()
            .min_w(0.0)
            .bg(tone(ui.scheme, |p| p.surface))
            .on_click(move |cx, _| {
                let id = item.with_untracked(cx, key);
                jump.act(cx, |controller| controller.open(id));
            }),
        text(bind(move |rt| {
            item.with(rt, |chat| {
                if chat.unconfirmed {
                    "Not confirmed"
                } else {
                    "Working…"
                }
                .to_owned()
            })
        }))
        .text_size(sized(11.0))
        .text_color(tone(ui.scheme, |p| p.muted))
        .shrink(0.0),
        button(bind(move |rt| {
            if expanded.get(rt) { "Hide" } else { "Details" }.to_owned()
        }))
        .label(bind(move |rt| {
            let verb = if expanded.get(rt) { "Hide" } else { "Show" };
            item.with(rt, |chat| format!("{verb} details of {}", chat.title))
        }))
        .bg(tone(ui.scheme, |p| p.raised))
        .shrink(0.0)
        .on_click(move |cx, _| expanded.update(cx, |open| *open = !*open)),
        button("Interrupt")
            .label(bind(move |rt| {
                item.with(rt, |chat| format!("Interrupt {}", chat.title))
            }))
            .bg(tone(ui.scheme, |p| p.raised))
            .disabled(bind(move |rt| !item.with(rt, |chat| chat.can_interrupt)))
            .when_disabled(|style| style.opacity(0.45))
            .shrink(0.0)
            .on_click(move |cx, _| {
                let id = item.with_untracked(cx, key);
                app.act(cx, |controller| controller.interrupt_chat(id));
            }),
    ))
    .items_center()
    .gap(8.0)
}
