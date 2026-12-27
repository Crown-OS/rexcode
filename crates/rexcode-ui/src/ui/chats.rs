//! The transcript and composer of the selected chat.

mod find;
pub(super) mod scroll;

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use self::find::Find;
use self::scroll::{ROW_ESTIMATE, Session, Tracker};
use super::markdown::mounted;
use super::theme::{self, tone};
use super::{App, accented, banner};
use crate::Controller;
use crate::present::{Entry, EntryKey, Speaker};

/// Scrolled this close to the end, the transcript follows new text.
const FOLLOW_SLACK: f32 = 32.0;

pub(super) fn view(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.selected),
        move |cx, selected| {
            let Some(selected) = selected else {
                return vstack(
                    text("Select a chat, or create one in the sidebar.")
                        .text_color(tone(ui.scheme, |p| p.muted)),
                )
                .items_center()
                .justify_center()
                .flex_1()
                .boxed();
            };
            chat(cx, app.clone(), selected).boxed()
        },
    )
    .flex_1()
    .min_h(0.0)
}

/// Built anew for each chat, so the caret does not carry over. The scroll
/// position is restored from where this chat was left.
fn chat(cx: &mut Cx, app: App, id: ConversationId) -> impl View + use<> {
    let ui = app.ui;
    let handle = ScrollHandle::new(cx);
    let session = Session::new(app.scroll.clone(), id);
    let follow = cx.store(session.follows());
    // Set before the list is built, so that it anchors on this row.
    if let Some(top) = ui
        .entries
        .with_untracked(cx, |entries| session.restore(entries))
    {
        handle.offset().set(cx, Vector::new(0.0, top));
    }
    let tracker = Tracker {
        session: session.clone(),
        handle,
        viewport: cx.signal(Rect::default()),
        entries: ui.entries,
    };
    let viewport_rect = tracker.viewport;
    let sent = session.clone();
    cx.effect(move |runtime| sent.set_follow(follow.with(runtime, |follow| *follow)));
    cx.effect(move |runtime| {
        let content = handle.content_size().get(runtime);
        let viewport = handle.size().get(runtime);
        if content.height > viewport.height && follow.with(runtime, |follow| *follow) {
            handle.scroll_to_offset(runtime, Vector::new(0.0, content.height));
        }
    });

    let find = Find::new(
        cx,
        ui.scheme,
        ui.entries,
        ui.history_version,
        handle,
        follow,
    );
    let list = variable_list(ui.entries, entry_key, ROW_ESTIMATE, {
        let app = app.clone();
        move |cx, item| {
            let key = item.with_untracked(cx, entry_key);
            tracker
                .clone()
                .row(key, find.measured(key, entry(cx, app.clone(), item, find)))
        }
    })
    .scroll_handle(handle)
    .on_scroll(move |cx, _| {
        find.user_scrolled(cx);
        let at_end = at_end(cx, handle);
        session.scrolled(at_end);
        follow.update(cx, |follow| *follow = at_end);
    })
    .flex_1()
    .min_h(0.0)
    .px(20.0);
    let transcript = scroll::watch(list, move |cx, rect| {
        cx.effect(move |runtime| {
            let rect = rect.get(runtime);
            if viewport_rect.with_untracked(runtime, |current| *current != rect) {
                viewport_rect.set(runtime, rect);
            }
        });
    })
    .flex_1()
    .min_h(0.0);

    vstack((
        hstack((
            text(bind(move |rt| {
                ui.chrome.with(rt, |c| c.transcript_hint.to_owned())
            }))
            .text_color(tone(ui.scheme, |p| p.muted)),
            spacer(),
            find.button(),
        ))
        .items_center()
        .px(20.0)
        .shrink(0.0),
        find.bar(),
        transcript,
        banner(ui, |chrome| {
            let error = chrome.sync_error.as_ref()?;
            Some(format!("Not up to date: {error}"))
        }),
        unconfirmed(app.clone()),
        composer(app, follow),
    ))
    .items_stretch()
    .gap(4.0)
    .flex_1()
    .min_h(0.0)
}

fn entry_key(entry: &Entry) -> EntryKey {
    entry.key
}

/// Whether the transcript is scrolled close enough to its end to follow it.
fn at_end(runtime: &Runtime, handle: ScrollHandle) -> bool {
    let offset = handle.offset().with_untracked(runtime, |offset| offset.y);
    let viewport = handle.size().with_untracked(runtime, |size| size.height);
    let content = handle
        .content_size()
        .with_untracked(runtime, |size| size.height);
    offset + viewport >= content - FOLLOW_SLACK
}

fn entry(cx: &mut Cx, app: App, item: Signal<Entry>, find: Find) -> impl View + use<> {
    let ui = app.ui;
    // The key and speaker of a row, and whether it has unsent text, never change.
    let (key, speaker, restorable) = item.with_untracked(cx, |entry| {
        (entry.key, entry.speaker, entry.unsent.is_some())
    });
    let name = match speaker {
        Speaker::You => "You",
        Speaker::Assistant => "Assistant",
        Speaker::Notice => "Notice",
    };
    let restore = restorable.then(|| {
        let app = app.clone();
        button("Edit and resend")
            .self_start()
            .bg(tone(ui.scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let Some(unsent) = item.with_untracked(cx, |entry| entry.unsent.clone()) else {
                    return;
                };
                // Do not replace something the user is writing.
                if ui.draft.with_untracked(cx, String::is_empty) {
                    app.act(cx, |controller| controller.set_draft(unsent));
                }
            })
    });
    let (left, right) = match speaker {
        Speaker::You => (64.0, 0.0),
        Speaker::Assistant | Speaker::Notice => (0.0, 64.0),
    };
    vstack(
        vstack((
            text(name)
                .text_size(11.0)
                .font_semibold()
                .text_color(tone(ui.scheme, |p| p.muted)),
            if speaker == Speaker::Assistant {
                super::markdown::reply(cx, item, ui.scheme, find.text_hook(key)).boxed()
            } else {
                let hook = find.text_hook(key);
                let plain = text(bind(move |rt| item.with(rt, |entry| entry.text.clone())));
                mounted(plain.leading(1.4), move |cx, node| hook(cx, (0, 0), node)).boxed()
            },
            restore,
        ))
        .items_stretch()
        .ml(left)
        .mr(right)
        .p(12.0)
        .gap(6.0)
        .rounded(12.0)
        .border(1.0)
        .border_color(bind(find.border(key)))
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
    .pb(10.0)
}

/// Retry or discard a submission that has no receipt.
fn unconfirmed(app: App) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.chrome.with(rt, |c| c.submission_error.is_some()),
        move |_, failed| {
            if !failed {
                return vstack(()).display_none().boxed();
            }
            let retry = app.clone();
            let discard = app.clone();
            hstack((
                text(bind(move |rt| {
                    ui.chrome.with(rt, |c| {
                        let error = c.submission_error.as_deref().unwrap_or_default();
                        format!("Not confirmed: {error}")
                    })
                }))
                .flex_1()
                .min_w(0.0),
                accented(button("Retry"), ui.scheme)
                    .on_click(move |cx, _| retry.act(cx, Controller::retry)),
                button("Discard").on_click(move |cx, _| discard.act(cx, Controller::discard)),
            ))
            .items_center()
            .gap(8.0)
            .mx(20.0)
            .p(10.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}

fn composer(app: App, follow: Store<bool>) -> impl View {
    let ui = app.ui;
    let send = {
        let app = app.clone();
        move |cx: &mut Cx| {
            // The shortcut works while the button is disabled.
            if ui.chrome.with_untracked(cx, |c| c.can_send) {
                follow.update(cx, |follow| *follow = true);
                app.act(cx, Controller::send);
            }
        }
    };
    let enter_sends =
        std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(std::ffi::OsStr::new("ctrl-enter"));
    let submit = send.clone();
    let edit = app.clone();
    let transfer = app.clone();
    vstack((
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
            .on_submit(move |cx, _| submit(cx)),
        hstack((
            text(bind(move |rt| {
                let running = ui.elapsed.get(rt);
                ui.chrome.with(rt, |c| {
                    if c.activity.is_empty() {
                        if enter_sends {
                            "Shift+Enter for a new line"
                        } else {
                            "Ctrl+Enter sends"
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
            .text_color(tone(ui.scheme, |p| p.muted)),
            spacer(),
            keyed(
                move |rt| ui.chrome.with(rt, |c| c.lifted),
                move |_, lifted| {
                    let transfer = transfer.clone();
                    button(if lifted { "Insert draft" } else { "Move draft" })
                        .bg(tone(ui.scheme, |p| p.raised))
                        .disabled(bind(move |rt| {
                            ui.chrome.with(rt, |c| c.sending)
                                || (!lifted && ui.draft.with(rt, |d| d.trim().is_empty()))
                        }))
                        .when_disabled(|style| style.opacity(0.45))
                        .on_click(move |cx, _| transfer.act(cx, Controller::move_draft))
                },
            ),
            button("Interrupt")
                .bg(tone(ui.scheme, |p| p.raised))
                .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_interrupt)))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| app.act(cx, Controller::interrupt)),
            accented(button("Send"), ui.scheme)
                .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_send)))
                .on_click(move |cx, _| send(cx)),
        ))
        .items_center()
        .gap(8.0),
    ))
    .items_stretch()
    .gap(8.0)
    .px(20.0)
    .pt(8.0)
    .pb(16.0)
    .shrink(0.0)
}

fn elapsed(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!(
            "{}h {}m {}s",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        ),
    }
}

#[test]
fn running_timer_always_shows_seconds() {
    for (seconds, label) in [
        (0, "0s"),
        (42, "42s"),
        (60, "1m 0s"),
        (202, "3m 22s"),
        (3600, "1h 0m 0s"),
        (3922, "1h 5m 22s"),
        (86400, "24h 0m 0s"),
    ] {
        assert_eq!(elapsed(seconds), label);
    }
}
