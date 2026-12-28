//! The transcript and composer of the selected chat.

mod checklist;
pub(super) mod chips;
mod commands;
pub(super) mod composer;
pub(super) mod file_mentions;
mod find;
mod list_break;
pub(super) mod mentions;
mod message;
mod opening;
mod pictures;
mod reply;
pub(super) mod scroll;

use crownui::ext::NodeId;
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use self::composer::composer;
use self::find::Find;
use self::pictures::Pictures;
use self::scroll::{Positions, Session, Tracker};
use super::markdown::mounted;
use super::theme::typography::sized;
use super::theme::{self, Look, tone};
use super::{App, accented, banner, set};
use crate::Controller;
use crate::model::split_message;
use crate::present::{Entry, EntryKey, Speaker};

/// Scrolled this close to the end, the transcript follows new text.
const FOLLOW_SLACK: f32 = 32.0;
/// The height a transcript list assumes for a row it has not laid out.
pub(super) const ROW_ESTIMATE: f32 = scroll::ROW_ESTIMATE;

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

/// The scrolling of one shown transcript. Every pane has its own, while where
/// a chat was left is kept for whichever pane shows it next.
#[derive(Clone)]
pub(super) struct Place {
    tracker: Tracker,
    /// Whether new text is scrolled into view.
    pub(super) follow: Signal<bool>,
}

impl Place {
    /// Restores where `id` was left. Call this before building its list, so
    /// that the list anchors on the restored row.
    pub(super) fn new(
        cx: &mut Cx,
        positions: Positions,
        id: ConversationId,
        entries: Signal<Vec<Entry>>,
    ) -> Self {
        let handle = ScrollHandle::new(cx);
        let session = Session::new(positions, id);
        let follow = cx.signal(session.follows());
        if !session.follows() {
            // Restored tabs can mount before the first replay. Subscribe only
            // until history arrives so later deltas never rewind a live list.
            let pending = session.clone();
            let mut waiting = true;
            cx.effect(move |rt| {
                if waiting
                    && !pending.follows()
                    && let Some(top) = entries.with(rt, |rows| pending.restore(rows))
                {
                    waiting = false;
                    handle.offset().set(rt, Vector::new(0.0, top));
                }
            });
        }
        let sent = session.clone();
        cx.effect(move |runtime| sent.set_follow(follow.get(runtime)));
        cx.effect(move |runtime| {
            let content = handle.content_size().get(runtime);
            let viewport = handle.size().get(runtime);
            if content.height > viewport.height && follow.get(runtime) {
                handle.scroll_to_offset(runtime, Vector::new(0.0, content.height));
            }
        });
        let tracker = Tracker {
            follow,
            session,
            handle,
            viewport: cx.signal(Rect::default()),
            entries,
        };
        Self { tracker, follow }
    }

    pub(super) fn handle(&self) -> ScrollHandle {
        self.tracker.handle
    }

    /// Wraps the view of the row `key` to remember where it is.
    pub(super) fn row<V: View>(
        &self,
        key: EntryKey,
        speaker: Speaker,
        content: V,
    ) -> impl View + use<V> {
        self.tracker.clone().row(key, speaker, content)
    }

    /// Call when the user scrolls the list.
    pub(super) fn scrolled(&self, cx: &mut Cx) {
        let at_end = at_end(cx, self.tracker.handle);
        self.tracker.session.scrolled(at_end);
        // Only on a change: following again scrolls to the very end.
        set(cx, self.follow, at_end);
    }

    /// The list, filling its column, with its place in the window observed.
    pub(super) fn watch<V: View>(&self, list: V) -> impl View + use<V> {
        let viewport = self.tracker.viewport;
        scroll::watch(list, move |cx, rect| {
            cx.effect(move |runtime| {
                let rect = rect.get(runtime);
                if viewport.with_untracked(runtime, |current| *current != rect) {
                    viewport.set(runtime, rect);
                }
            });
        })
        .flex_1()
        .min_h(0.0)
    }
}

/// Offered while a transcript is scrolled away. Pressing it follows new text
/// again and gives the keyboard to the composer of the same pane, `field`.
pub(super) fn jump(
    scheme: Signal<Look>,
    follow: Signal<bool>,
    field: Store<Option<NodeId>>,
    label: impl Fn(&mut Runtime) -> String + Copy + 'static,
) -> impl View {
    show(
        bind(move |rt| !follow.get(rt)),
        move || {
            hstack(
                button("Jump to latest")
                    .label(bind(label))
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, _| {
                        follow.set(cx, true);
                        if let Some(field) = field.with(cx, |field| *field) {
                            cx.request_focus(field);
                        }
                    }),
            )
            .justify_center()
        },
        || vstack(()).display_none(),
    )
    .shrink(0.0)
}

/// Built anew for each chat, so the caret does not carry over. The scroll
/// position is restored from where this chat was left.
fn chat(cx: &mut Cx, app: App, id: ConversationId) -> impl View + use<> {
    let ui = app.ui;
    let place = Place::new(cx, app.scroll.clone(), id, ui.entries);
    let handle = place.handle();
    let follow = place.follow;
    let field = cx.store(None);
    let replies = cx.signal(0_u32);

    let find = Find::new(
        cx,
        ui.scheme,
        ui.entries,
        ui.history_version,
        handle,
        follow,
    );
    let controller = app.controller.clone();
    let pictures = Pictures::new(cx, ui.scheme, move || {
        let controller = controller.try_borrow().ok()?;
        Some(controller.as_ref()?.files().root().to_owned())
    });
    let list = variable_list(ui.entries, entry_key, ROW_ESTIMATE, {
        let app = app.clone();
        let place = place.clone();
        let pictures = pictures.clone();
        move |cx, item| {
            let key = item.with_untracked(cx, entry_key);
            let row = entry(cx, app.clone(), item, find, &pictures, replies);
            place.row(
                key,
                item.with_untracked(cx, |entry| entry.speaker),
                find.measured(key, row),
            )
        }
    })
    .scroll_handle(handle)
    .on_scroll({
        let place = place.clone();
        move |cx, _| {
            find.user_scrolled(cx);
            place.scrolled(cx);
        }
    })
    .flex_1()
    .min_h(0.0)
    .px(if ui.workspace { 33.0 } else { 20.0 });
    let transcript = place.watch(list);

    let agent = cx.signal(String::new());
    let source = app.clone();
    cx.effect(move |runtime| {
        // A replay that brings a binding also changes the listed title.
        source.ui.chats.with(runtime, |_| ());
        if let Some(found) = super::sidebar_activity::agent_of(&source, id) {
            set(runtime, agent, found);
        }
    });

    vstack((
        hstack((
            text(bind(move |rt| agent.with(rt, String::clone)))
                .truncate()
                .min_w(0.0)
                .mr(8.0)
                .text_size(sized(12.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
            text(bind(move |rt| {
                ui.chrome.with(rt, |c| {
                    // An opening chat is blank, then a skeleton.
                    if c.opening { "" } else { c.transcript_hint }.to_owned()
                })
            }))
            .text_color(tone(ui.scheme, |p| p.muted)),
            spacer(),
            find.button(),
        ))
        .items_center()
        .px(20.0)
        .shrink(0.0),
        find.bar(),
        opening::view(ui.chrome, ui.scheme),
        transcript,
        jump(ui.scheme, follow, field, |_| "Jump to latest".to_owned()),
        banner(ui, |chrome| {
            let error = chrome.sync_error.as_ref()?;
            Some(format!("Not up to date: {error}"))
        }),
        unconfirmed(app.clone()),
        checklist::view(cx, &app, id),
        reply::quotation(app.clone(), replies),
        scroll_view(
            keyed(
                move |rt| replies.get(rt),
                move |_, _| composer(app.clone(), id, follow, field, find),
            )
            .flex_col()
            .items_stretch()
            .shrink(0.0),
        )
        .max_h(bind(move |rt| ui.composer_limit.get(rt)))
        .min_h(0.0),
        pictures.lightbox(),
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

fn entry(
    cx: &mut Cx,
    app: App,
    item: Signal<Entry>,
    find: Find,
    pictures: &Pictures,
    replies: Signal<u32>,
) -> impl View + use<> {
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
                    app.act(cx, |controller| controller.restore_draft(&unsent));
                }
            })
    });
    // A sent message never changes, so neither do the chats it names.
    let (sent, references, body_len) = if speaker == Speaker::You {
        item.with_untracked(cx, |entry| {
            let (body, references) = split_message(&entry.text);
            let attachments = Pictures::sent_paths(body);
            (attachments, references, Some(body.len()))
        })
    } else {
        (Vec::new(), Vec::new(), None)
    };
    let sent = pictures.sent(cx, key, sent);
    let linked = (!references.is_empty()).then(|| mentions::cards(app.clone(), references));
    let answer =
        (speaker != Speaker::Notice).then(|| reply::button_for(app.clone(), item, replies));
    let workspace = ui.workspace;
    let body = if speaker == Speaker::Assistant {
        vstack((
            super::markdown::reply(cx, item, ui.scheme, find.text_hook(key)),
            pictures.reply(cx, key, item),
            super::file_links::view(cx, app, item),
        ))
        .items_stretch()
        .boxed()
    } else {
        let hook = find.text_hook(key);
        let plain = text(bind(move |rt| {
            item.with(rt, |entry| match body_len {
                Some(len) => entry.text.get(..len).unwrap_or(&entry.text).to_owned(),
                None => entry.text.clone(),
            })
        }));
        let plain = if workspace {
            plain.text_size(sized(15.0)).leading(1.6)
        } else {
            plain.leading(1.4)
        };
        mounted(plain, move |cx, node| hook(cx, (0, 0), node)).boxed()
    };
    if workspace {
        let extras = (sent, linked, restore, answer);
        return message::row(ui.scheme, find, key, speaker, body, extras).boxed();
    }
    let (left, right) = match speaker {
        Speaker::You => (64.0, 0.0),
        Speaker::Assistant | Speaker::Notice => (0.0, 64.0),
    };
    vstack(
        vstack(
            vstack((
                text(name)
                    .text_size(sized(11.0))
                    .font_semibold()
                    .text_color(tone(ui.scheme, |p| p.muted)),
                body,
                sent,
                linked,
                restore,
                answer,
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
        .w_full()
        .max_w(super::theme::typography::conversation_width()),
    )
    .items_center()
    .pb(10.0)
    .boxed()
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
