//! Tasks of the current run, and the turn activity of the chats.

pub(super) mod activity;

use crownui::prelude::*;

use super::theme::typography::sized;
use super::theme::{palette, tone};
use super::{App, accented};
use crate::Controller;
use crate::present::TaskCard;

pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        // Each visit to the dashboard starts on the tasks.
        let show_activity = cx.signal(false);
        let tab = move |name: &'static str, activity: bool| {
            button(name)
                .bg(bind(move |rt| {
                    let chosen = show_activity.get(rt) == activity;
                    let palette = palette(ui.scheme.get(rt));
                    if chosen {
                        palette.raised
                    } else {
                        palette.window
                    }
                }))
                .on_click(move |cx, _| show_activity.set(cx, activity))
        };
        vstack((
            hstack((tab("Show tasks", false), tab("Show activity", true)))
                .gap(8.0)
                .shrink(0.0),
            keyed(
                move |rt| show_activity.get(rt),
                move |_, shown| {
                    if shown {
                        activity::view(app.clone()).boxed()
                    } else {
                        tasks(app.clone()).boxed()
                    }
                },
            )
            .flex_col()
            .items_stretch()
            .flex_1()
            .min_h(0.0),
        ))
        .items_stretch()
        .gap(12.0)
        .px(20.0)
        .pb(16.0)
        .flex_1()
        .min_h(0.0)
    })
}

fn tasks(app: App) -> impl View {
    let ui = app.ui;
    let reload = app.clone();
    let list = variable_list(ui.tasks, task_key, 120.0, {
        let app = app.clone();
        move |_, item| card(app.clone(), item)
    })
    .flex_1()
    .min_h(0.0);

    vstack((
        hstack((
            text(bind(move |rt| ui.chrome.with(rt, |c| c.summary.clone())))
                .text_color(tone(ui.scheme, |p| p.muted))
                .flex_1()
                .min_w(0.0),
            button("Reload")
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| reload.act(cx, Controller::reload_dashboard)),
        ))
        .items_center()
        .gap(8.0),
        text(bind(move |rt| {
            ui.chrome.with(rt, |c| c.board_message.clone())
        }))
        .text_color(tone(ui.scheme, |p| p.muted)),
        list,
    ))
    .items_stretch()
    .gap(12.0)
    .flex_1()
    .min_h(0.0)
}

fn task_key(task: &TaskCard) -> (usize, String) {
    (task.position, task.id.clone())
}

fn card(app: App, item: Signal<TaskCard>) -> impl View {
    let ui = app.ui;
    let open = keyed(
        move |rt| item.with(rt, |task| task.conversation),
        move |_, conversation| {
            let Some(conversation) = conversation else {
                return vstack(()).display_none().boxed();
            };
            let app = app.clone();
            accented(button("Open chat"), ui.scheme)
                .self_start()
                .on_click(move |cx, _| {
                    app.act(cx, |controller| controller.open(conversation));
                })
                .boxed()
        },
    );
    vstack(
        vstack((
            hstack((
                text(bind(move |rt| item.with(rt, |task| task.title.clone())))
                    .font_semibold()
                    .flex_1()
                    .min_w(0.0),
                text(bind(move |rt| item.with(rt, |task| task.status.to_owned())))
                    .text_size(sized(12.0))
                    .px(8.0)
                    .py(2.0)
                    .rounded(10.0)
                    .bg(tone(ui.scheme, |p| p.raised)),
            ))
            .items_center()
            .gap(8.0),
            text(bind(move |rt| item.with(rt, |task| task.id.clone())))
                .text_size(sized(11.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
            text(bind(move |rt| item.with(rt, |task| task.details.clone()))).leading(1.4),
            open,
        ))
        .items_stretch()
        .p(14.0)
        .gap(6.0)
        .rounded(12.0)
        .border(1.0)
        .border_color(tone(ui.scheme, |p| p.border))
        .bg(tone(ui.scheme, |p| p.surface)),
    )
    .items_stretch()
    .pb(10.0)
}
