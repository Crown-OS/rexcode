//! Live filtering of the sidebar chats by title and by archive. It only narrows
//! what is listed: the selected chat stays selected while its row is hidden.

use std::collections::BTreeSet;

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::set;
use super::theme::tone;
use crate::present::ChatItem;

/// The active chats, or the archived ones while `archive_view` is on, whose
/// title matches `query`. Kept up to date as any of these change.
pub(super) fn matching(
    cx: &mut Cx,
    chats: Signal<Vec<ChatItem>>,
    archived: Signal<BTreeSet<ConversationId>>,
    archive_view: Signal<bool>,
    query: Signal<String>,
) -> Signal<Vec<ChatItem>> {
    let shown = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let needle = query.with(runtime, |query| query.trim().to_lowercase());
        let wanted = archive_view.get(runtime);
        let hidden = archived.with(runtime, Clone::clone);
        let found: Vec<ChatItem> = chats.with(runtime, |chats| {
            chats
                .iter()
                .filter(|chat| hidden.contains(&chat.id) == wanted)
                .filter(|chat| matches_title(&chat.title, &needle))
                .cloned()
                .collect()
        });
        set(runtime, shown, found);
    });
    shown
}

/// The archive toggle, the filter field, a button to clear it, and a note when
/// there is nothing to list.
pub(super) fn controls(
    query: Signal<String>,
    archive_view: Signal<bool>,
    shown: Signal<Vec<ChatItem>>,
    scheme: Signal<crate::ui::theme::Look>,
) -> impl View {
    vstack((
        button(bind(move |rt| {
            if archive_view.get(rt) {
                "Show active".to_owned()
            } else {
                "Show archived".to_owned()
            }
        }))
        .bg(tone(scheme, |p| p.raised))
        .on_click(move |cx, _| {
            let next = !archive_view.get(cx);
            archive_view.set(cx, next);
        }),
        text_field(query, "Filter chats")
            .label("Filter chats")
            .w_full(),
        show(
            bind(move |rt| !query.with(rt, String::is_empty)),
            move || {
                button("Clear search")
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, _| query.set(cx, String::new()))
            },
            || vstack(()).display_none(),
        ),
        show(
            bind(move |rt| {
                let filtering = query.with(rt, |query| !query.trim().is_empty());
                shown.with(rt, Vec::is_empty) && filtering
            }),
            move || text("No matching chats").text_color(tone(scheme, |p| p.muted)),
            || vstack(()).display_none(),
        ),
        show(
            bind(move |rt| {
                let filtering = query.with(rt, |query| !query.trim().is_empty());
                let empty = shown.with(rt, Vec::is_empty);
                archive_view.get(rt) && empty && !filtering
            }),
            move || text("Nothing archived").text_color(tone(scheme, |p| p.muted)),
            || vstack(()).display_none(),
        ),
    ))
    .items_stretch()
    .gap(8.0)
    .shrink(0.0)
}

// The query is folded once per edit. Avoid allocating a lowercase copy of
// each ASCII title on every keystroke.
fn matches_title(title: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if title.is_ascii() {
        return title
            .as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()));
    }
    title.to_lowercase().contains(needle)
}

#[test]
fn title_matches_keep_unicode_and_empty_queries() {
    assert!(matches_title("Ångström", "ström"));
    assert!(matches_title("Alpha", "ph"));
    assert!(matches_title("Alpha", ""));
    assert!(!matches_title("Alpha", "alphabet"));
}
