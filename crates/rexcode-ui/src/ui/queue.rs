//! The queued follow-ups above a composer, for the selected chat and side
//! panes alike.

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::chats::chips;
use super::theme::tone;
use super::{App, accented};
use crate::Controller;
use crate::present::QueueView;

/// `shown` reads the queue of the chat `id`. `title` tells panes apart, and is
/// empty for the selected chat.
pub(super) fn view(
    app: App,
    id: ConversationId,
    title: impl Fn(&mut Runtime) -> String + 'static,
    shown: impl FnMut(&mut Runtime) -> QueueView + 'static,
) -> impl View {
    keyed(shown, move |cx, queue: QueueView| {
        if queue.items.is_empty() {
            return vstack(()).display_none().boxed();
        }
        let title = cx.untrack(|rt| title(rt));
        let suffix = if title.is_empty() {
            String::new()
        } else {
            format!(" in {title}")
        };
        let ui = app.ui;
        let resume = app.clone();
        let paused = queue.paused.then(|| {
            accented(button("Resume queue"), ui.scheme)
                .label(format!("Resume queue{suffix}"))
                .on_click(move |cx, event| {
                    event.stop_propagation();
                    resume.act(cx, |c| c.resume_queue(id));
                })
        });
        let heading = if queue.paused {
            format!("Queue paused · {}", queue.items.len())
        } else {
            format!("Queued · {}", queue.items.len())
        };
        let rows: Vec<_> = queue
            .items
            .into_iter()
            .enumerate()
            .map(|(at, item)| {
                let name = format!("queued message {}{suffix}", at + 1);
                if queue.editing == Some(item.id) {
                    editor(cx, app.clone(), id, name).boxed()
                } else {
                    row(
                        app.clone(),
                        id,
                        item.id,
                        item.text,
                        name,
                        queue.editing.is_some(),
                    )
                    .boxed()
                }
            })
            .collect();
        vstack((
            hstack((
                text(heading)
                    .text_size(12.0)
                    .text_color(tone(ui.scheme, |p| p.muted)),
                spacer(),
                paused,
            ))
            .items_center(),
            scroll_view(vstack(rows).items_stretch().gap(4.0)).max_h(if title.is_empty() {
                160.0
            } else {
                48.0
            }),
        ))
        .role(Role::Group)
        .label(format!("Message queue{suffix}"))
        .items_stretch()
        .gap(4.0)
        .boxed()
    })
    .flex_col()
    .items_stretch()
    .shrink(0.0)
}

fn row(
    app: App,
    id: ConversationId,
    message: u64,
    body: String,
    name: String,
    editing: bool,
) -> impl View {
    let ui = app.ui;
    let edit = app.clone();
    hstack((
        text(body).truncate().flex_1().min_w(0.0),
        button("Edit")
            .disabled(editing)
            .label(format!("Edit {name}"))
            .bg(tone(ui.scheme, |p| p.raised))
            .shrink(0.0)
            .on_click(move |cx, event| {
                event.stop_propagation();
                edit.act(cx, |c| c.edit_queued(id, message));
            }),
        button("Remove")
            .label(format!("Remove {name}"))
            .bg(tone(ui.scheme, |p| p.raised))
            .shrink(0.0)
            .on_click(move |cx, event| {
                event.stop_propagation();
                app.act(cx, |c| c.remove_queued(id, message));
            }),
    ))
    .items_center()
    .gap(6.0)
}

fn editor(cx: &mut Cx, app: App, id: ConversationId, name: String) -> impl View + use<> {
    let ui = app.ui;
    let body = app
        .controller
        .borrow()
        .as_ref()
        .and_then(|c| c.model().conversation(id))
        .and_then(|chat| chat.queue().edit_body().map(str::to_owned))
        .unwrap_or_default();
    let body = cx.signal(body);
    let typed = app.clone();
    let save = move |cx: &mut Cx, app: &App| app.act(cx, |c: &mut Controller| c.save_queued(id));
    let submit = app.clone();
    let click = app.clone();
    // The files of the edited text. Its attached chats are kept apart from it.
    let files = app.clone();
    let place = format!(" in {name}");
    let chips = keyed(
        move |rt| body.with(rt, |body| chips::attached(body)),
        move |_, paths| {
            let edit = files.clone();
            chips::row(
                &files,
                paths,
                &place,
                |_| false,
                move |cx, path| {
                    let next = body.with_untracked(cx, |body| chips::without(body, path));
                    body.set(cx, next.clone());
                    if let Some(controller) = edit.controller.borrow_mut().as_mut() {
                        controller.set_queued_edit(id, next);
                    }
                },
            )
        },
    )
    .flex_col()
    .items_stretch();
    vstack((
        chips,
        text_area(body, "Queued message")
            .configure(|kind| kind.submit_on_enter(true))
            .label(format!("Text of {name}"))
            .w_full()
            .h(64.0)
            .bg(tone(ui.scheme, |p| p.surface))
            .border(1.0)
            .border_color(tone(ui.scheme, |p| p.border))
            .on_input(move |cx, _| {
                let text = body.get(cx);
                if let Some(controller) = typed.controller.borrow_mut().as_mut() {
                    controller.set_queued_edit(id, text);
                }
            })
            .on_submit(move |cx, _| save(cx, &submit))
            .on_click(|_, event| event.stop_propagation()),
        hstack((
            spacer(),
            button("Cancel")
                .label(format!("Cancel editing {name}"))
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, event| {
                    event.stop_propagation();
                    app.act(cx, |c| c.cancel_queued_edit(id));
                }),
            accented(button("Save to queue"), ui.scheme)
                .label(format!("Save {name}"))
                .on_click(move |cx, event| {
                    event.stop_propagation();
                    save(cx, &click);
                }),
        ))
        .items_center()
        .gap(6.0),
    ))
    .items_stretch()
    .gap(4.0)
}
