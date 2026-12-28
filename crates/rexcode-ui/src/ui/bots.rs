//! Bot directory and the selected bot's conversation workspace.

pub(super) mod editor;
mod inspector;

use super::theme::{palette, tone, typography::sized};
use super::{App, Signals, set, sidebar_layout::SidebarLayout, splits};
use crate::bots::Bot;
use crownui::prelude::*;

pub(super) fn header(ui: Signals) -> impl View {
    hstack((
        button(bind(move |rt| {
            let mark = if ui.bot_list.get(rt) { "⌄" } else { "›" };
            ui.bots
                .with(rt, |bots| format!("{mark}  Bots   {}", bots.len()))
        }))
        .label("Bots")
        .justify_start()
        .flex_1()
        .bg(tone(ui.scheme, |p| p.sidebar))
        .on_click(move |cx, _| ui.bot_list.update(cx, |open| *open = !*open)),
        button("+")
            .label("New bot")
            .on_click(move |cx, _| ui.bot_editor.set(cx, Some(0))),
    ))
    .items_center()
    .gap(4.0)
}

pub(super) fn status(ui: Signals) -> impl View {
    hstack((
        text(bind(move |rt| ui.bot_status.get(rt))).flex_1(),
        button("Dismiss")
            .label("Dismiss bot notice")
            .on_click(move |cx, _| ui.bot_status.set(cx, String::new())),
    ))
    .bg(tone(ui.scheme, |p| p.warning))
    .text_color(tone(ui.scheme, |p| p.on_warning))
    .hidden(bind(move |rt| ui.bot_status.with(rt, String::is_empty)))
}

fn row(app: App, item: Signal<Bot>) -> impl View {
    let ui = app.ui;
    let name = bind(move |rt: &mut Runtime| item.with(rt, |bot| bot.name.clone()));
    let detail = text(bind(move |rt| {
        let active = ui.running.with(rt, |running| {
            running.iter().map(|r| r.id).collect::<Vec<_>>()
        });
        let active = item.with(rt, |bot| {
            active
                .iter()
                .any(|id| bot.home == Some(*id) || bot.chats.contains(id))
        });
        item.with(rt, |bot| {
            if active {
                return "●  Working".to_string();
            }
            if bot.paused {
                return "Paused".to_string();
            }
            let provider = bot.choice.agent.map_or("Default", |agent| agent.name());
            let count = bot.chats.len() + usize::from(bot.home.is_some());
            let unit = if count == 1 { "chat" } else { "chats" };
            format!("{provider}  ·  {count} {unit}")
        })
    }))
    .text_color(tone(ui.scheme, |p| p.muted))
    .text_size(sized(11.0))
    .truncate();
    let avatar = text(bind(move |rt| {
        item.with(rt, |bot| {
            bot.name.chars().take(1).collect::<String>().to_uppercase()
        })
    }))
    .font_bold()
    .text_color(rgb(0x171824))
    .rounded(8.0)
    .bg(bind(move |rt| {
        item.with(rt, |bot| {
            let colors = [0x86c9f7, 0xf5c575, 0x8cdac3, 0xf6a48d, 0xb3adf5, 0xf4adcb];
            rgb(colors[bot.id.wrapping_sub(1) as usize % colors.len()])
        })
    }))
    .p(7.0);
    hstack((
        avatar,
        vstack((
            button(name)
                .justify_start()
                .bg(bind(move |rt| {
                    let p = palette(ui.scheme.get(rt));
                    let selected = ui.chrome.with(rt, |c| c.selected);
                    if selected.is_some_and(|id| {
                        item.with(rt, |bot| bot.home == Some(id) || bot.chats.contains(&id))
                    }) {
                        p.raised
                    } else {
                        p.sidebar
                    }
                }))
                .on_click(move |cx, _| {
                    let id = item.with_untracked(cx, |bot| bot.id);
                    let mut message = String::new();
                    app.act(cx, |c| {
                        if let Err(error) = c.open_bot(id) {
                            message = format!("{error:#}");
                        }
                    });
                    set(cx, ui.bot_status, message);
                }),
            detail,
        ))
        .items_stretch()
        .flex_1()
        .min_w(0.0),
        button("···")
            .label(bind(move |rt| {
                item.with(rt, |b| format!("Edit bot {}", b.name))
            }))
            .bg(tone(ui.scheme, |p| p.sidebar))
            .on_click(move |cx, _| {
                let id = item.with_untracked(cx, |bot| bot.id);
                ui.bot_editor.set(cx, Some(id));
            }),
    ))
    .items_center()
    .gap(4.0)
    .pb(6.0)
}

pub(super) fn list(app: App) -> impl View {
    let ui = app.ui;
    component(move |cx| {
        let query = cx.signal(String::new());
        let shown = cx.signal(Vec::<Bot>::new());
        cx.effect(move |rt| {
            if !ui.bot_list.get(rt) {
                return;
            }
            let needle = query.with(rt, |q| q.trim().to_lowercase());
            let matches = ui.bots.with(rt, |bots| {
                bots.iter()
                    .filter(|b| needle.is_empty() || b.name.to_lowercase().contains(&needle))
                    .cloned()
                    .collect()
            });
            set(rt, shown, matches);
        });
        let rows = for_each(
            shown,
            |bot: &Bot| bot.id,
            move |_, item| row(app.clone(), item),
        )
        .flex_col()
        .items_stretch();
        vstack((
            text_field(query, "Search bots")
                .label("Search bots")
                .w_full(),
            text(bind(move |rt| {
                ui.bots.with(rt, |bots| {
                    if bots.is_empty() {
                        "Create your first bot with +".to_owned()
                    } else {
                        "No matching bots".to_owned()
                    }
                })
            }))
            .hidden(bind(move |rt| shown.with(rt, |bots| !bots.is_empty())))
            .text_size(sized(12.0)),
            scroll_view(rows).flex_1().min_h(0.0),
        ))
        .items_stretch()
        .gap(8.0)
        .flex_1()
        .min_h(0.0)
        .grow(bind(move |rt| if ui.bot_list.get(rt) { 1.0 } else { 0.0 }))
        .overflow_hidden()
        .hidden(bind(move |rt| !ui.bot_list.get(rt)))
    })
}

pub(super) fn workspace(app: App, layout: SidebarLayout) -> impl View {
    let ui = app.ui;
    let details = keyed(
        move |rt| {
            layout.window.get(rt) >= 1000.0
                && ui.panes.least_width(rt) == 0.0
                && ui.dock.required(rt, 0.0) == 0.0
        },
        {
            let app = app.clone();
            move |_, visible| {
                if visible {
                    inspector::view(app.clone()).boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            }
        },
    )
    .flex_col()
    .items_stretch()
    .h_full()
    .shrink(0.0);
    hstack((
        vstack(splits::view(app))
            .flex_1()
            .items_stretch()
            .min_w(0.0)
            .min_h(0.0),
        details,
    ))
    .items_stretch()
    .flex_1()
    .min_h(0.0)
}
