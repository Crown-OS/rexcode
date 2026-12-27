//! Live filtering of the sidebar chats by title. It only narrows what is listed:
//! the selected chat stays selected while its row is hidden.

use crownui::prelude::*;

use super::set;
use super::theme::tone;
use crate::present::ChatItem;

/// The chats whose title matches `query`, kept up to date as either changes.
pub(super) fn matching(
    cx: &mut Cx,
    chats: Signal<Vec<ChatItem>>,
    query: Signal<String>,
) -> Signal<Vec<ChatItem>> {
    let shown = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let needle = query.with(runtime, |query| query.trim().to_lowercase());
        let found: Vec<ChatItem> = chats.with(runtime, |chats| {
            chats
                .iter()
                .filter(|chat| matches_title(&chat.title, &needle))
                .cloned()
                .collect()
        });
        set(runtime, shown, found);
    });
    shown
}

/// The filter field, a button to clear it, and a note when nothing matches.
pub(super) fn controls(
    query: Signal<String>,
    shown: Signal<Vec<ChatItem>>,
    scheme: Signal<ColorScheme>,
) -> impl View {
    vstack((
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
