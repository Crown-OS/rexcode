//! Chats attached to a draft: their chips, the picker and the links on sent
//! messages. Only a chat's ID and title ever leave this desktop with them.

use std::collections::BTreeSet;

use crownui::ext::NodeId;
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, Signals, private};
use super::composer::focus;
use crate::model::{Reference, compose_message};

/// Add stable identities to otherwise indistinguishable choices. These
/// display labels never become part of the outgoing message.
fn distinguish(rows: &mut [Reference]) {
    let mut names = std::collections::HashMap::new();
    for row in rows.iter() {
        *names.entry(row.title.clone()).or_insert(0usize) += 1;
    }
    for row in rows {
        if names[&row.title] > 1 {
            row.title = format!("{} · {}", row.title, row.id);
        }
    }
}

/// Matches listed on one page.
const SHOWN: usize = 8;

/// A button named `title` that goes to the chat `id`, disabled while that chat
/// is not listed here, so that following a link never adds an unknown chat.
fn link(
    app: App,
    id: ConversationId,
    title: impl Fn(&mut Runtime) -> String + Clone + 'static,
    action: &'static str,
) -> impl View {
    let ui = app.ui;
    let name = title.clone();
    button(bind(title))
        .label(bind(move |rt| format!("{action} {}", name(rt))))
        .text_size(sized(12.0))
        .bg(tone(ui.scheme, |p| p.raised))
        .disabled(bind(move |rt| !listed(ui, rt, id)))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, event| {
            event.stop_propagation();
            app.act(cx, |controller| controller.open(id));
        })
}

fn listed(ui: Signals, runtime: &mut Runtime, id: ConversationId) -> bool {
    ui.chats
        .with(runtime, |chats| chats.iter().any(|chat| chat.id == id))
}

/// The title of a sent link: the listed chat's title now, or else the one it
/// was sent with, as also while the chat's history has not named it. Email
/// addresses are masked while they are to be hidden.
fn sent_title(app: &App, runtime: &mut Runtime, sent: &Reference) -> String {
    // A new title also changes the listed chats.
    app.ui.chats.with(runtime, |_| ());
    let current = app.controller.try_borrow().ok().and_then(|controller| {
        let chat = controller.as_ref()?.model().conversation(sent.id)?;
        chat.title().map(str::to_owned)
    });
    let mut title = current.unwrap_or_else(|| sent.title.clone());
    if app.ui.scheme.with(runtime, |look| look.hide_emails) {
        private::hide(&mut title, &BTreeSet::new(), &mut Vec::new());
    }
    title
}

/// Links to the chats a sent message named.
pub(in crate::ui) fn cards(app: App, references: Vec<Reference>) -> impl View {
    let links: Vec<_> = references
        .into_iter()
        .map(|reference| {
            let id = reference.id;
            let source = app.clone();
            let title = move |rt: &mut Runtime| sent_title(&source, rt, &reference);
            link(app.clone(), id, title, "Open chat")
        })
        .collect();
    hstack(links).flex_row().flex_wrap().gap(6.0)
}

/// The chips of the draft of `target`, with the text they add to the message.
/// The draft in `field` gets the keyboard back after a change.
pub(super) fn chips(app: App, target: ConversationId, field: Store<Option<NodeId>>) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.attached.clone()),
        move |_, attached| {
            if attached.is_empty() {
                return vstack(()).display_none().boxed();
            }
            let chips: Vec<_> = attached
                .iter()
                .map(|reference| {
                    let remove = app.clone();
                    let id = reference.id;
                    let title = reference.title.clone();
                    hstack((
                        link(
                            app.clone(),
                            id,
                            move |_| title.clone(),
                            "Open attached chat",
                        ),
                        button("×")
                            .label(format!("Remove attached chat {}", reference.title))
                            .text_size(sized(12.0))
                            .bg(tone(ui.scheme, |p| p.raised))
                            .disabled(bind(move |rt| ui.chrome.with(rt, |c| c.sending)))
                            .when_disabled(|style| style.opacity(0.45))
                            .on_click(move |cx, event| {
                                event.stop_propagation();
                                remove.act(cx, |controller| controller.detach(target, id));
                                focus(cx, field);
                            }),
                    ))
                    .gap(2.0)
                })
                .collect();
            let preview = format!(
                "Sent after your message:\n{}",
                compose_message("", &attached)
            );
            vstack((
                hstack(chips).flex_row().flex_wrap().gap(6.0),
                text(preview)
                    .text_size(sized(11.0))
                    .text_color(tone(ui.scheme, |p| p.muted)),
            ))
            .items_stretch()
            .gap(4.0)
            .boxed()
        },
    )
    .shrink(0.0)
}

/// A button that lists the other chats, to attach one to `target`.
pub(super) fn picker(app: App, target: ConversationId, field: Store<Option<NodeId>>) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        // What is on offer while the list is open.
        let offered = cx.signal(None::<Vec<Reference>>);
        let query = cx.signal(String::new());
        let page = cx.signal(0usize);
        cx.effect(move |rt| {
            query.with(rt, |_| ());
            page.set(rt, 0);
        });
        let toggle = app.clone();
        let panel = keyed(
            move |rt| offered.with(rt, Option::is_some),
            move |_, open| {
                if !open {
                    return vstack(()).display_none().boxed();
                }
                let app = app.clone();
                let matches = keyed(
                    move |rt| {
                        let wanted = query.with(rt, |query| query.trim().to_lowercase());
                        let at = page.get(rt);
                        offered.with(rt, |offered| {
                            let mut matches = offered
                                .iter()
                                .flatten()
                                .filter(|r| {
                                    wanted.is_empty() || r.title.to_lowercase().contains(&wanted)
                                })
                                .skip(at);
                            let found = matches.by_ref().take(SHOWN).cloned().collect::<Vec<_>>();
                            (at, found, matches.next().is_some())
                        })
                    },
                    move |_, (at, found, more)| {
                        if found.is_empty() {
                            return text("No chats to attach")
                                .text_color(tone(ui.scheme, |p| p.muted))
                                .boxed();
                        }
                        let rows: Vec<_> = found
                            .into_iter()
                            .map(|reference| {
                                let app = app.clone();
                                let id = reference.id;
                                button(reference.title.clone())
                                    .label(format!("Attach {}", reference.title))
                                    .justify_start()
                                    .bg(tone(ui.scheme, |p| p.surface))
                                    .on_click(move |cx, event| {
                                        event.stop_propagation();
                                        app.act(cx, |controller| controller.attach(target, id));
                                        offered.set(cx, None);
                                        focus(cx, field);
                                    })
                            })
                            .collect();
                        let buttons = if at > 0 || more {
                            hstack((
                                button("Previous chats").disabled(at == 0).on_click(
                                    move |cx, e| {
                                        e.stop_propagation();
                                        page.set(cx, at.saturating_sub(SHOWN));
                                    },
                                ),
                                button("More chats").disabled(!more).on_click(move |cx, e| {
                                    e.stop_propagation();
                                    page.set(cx, at + SHOWN);
                                }),
                            ))
                            .boxed()
                        } else {
                            vstack(()).display_none().boxed()
                        };
                        vstack((vstack(rows).items_stretch().gap(2.0), buttons))
                            .items_stretch()
                            .boxed()
                    },
                );
                vstack((
                    text_field(query, "Find a chat to attach")
                        .label("Find a chat to attach")
                        .w_full()
                        .on_click(|_, event| event.stop_propagation()),
                    matches,
                ))
                .items_stretch()
                .gap(4.0)
                .p(8.0)
                .rounded(8.0)
                .border(1.0)
                .border_color(tone(ui.scheme, |p| p.border))
                .boxed()
            },
        );
        vstack((
            panel,
            button("Attach chat")
                .self_start()
                .text_size(sized(12.0))
                .bg(tone(ui.scheme, |p| p.raised))
                .disabled(bind(move |rt| ui.chrome.with(rt, |c| c.sending)))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, event| {
                    event.stop_propagation();
                    let next = if offered.with_untracked(cx, Option::is_some) {
                        None
                    } else {
                        let controller = toggle.controller.borrow();
                        controller.as_ref().map(|c| {
                            let mut rows = c.attachable(target);
                            distinguish(&mut rows);
                            rows
                        })
                    };
                    page.set(cx, 0);
                    query.set(cx, String::new());
                    offered.set(cx, next);
                }),
        ))
        .items_stretch()
        .gap(4.0)
        .shrink(0.0)
    })
}
