//! What a chat shows while its history is on the way: nothing for a moment,
//! then a skeleton of a conversation.

use std::time::Duration;

use crownui::prelude::*;

use super::super::theme::typography::conversation_width;
use super::super::theme::{Look, tone};
use crate::present::Chrome;

/// A chat that arrives sooner than this never flashes a skeleton.
const SKELETON_AFTER: Duration = Duration::from_millis(400);

/// The skeleton of the selected chat. Its one timer lives only while the chat
/// is opening: the history arriving, or another chat being shown, cancels it.
pub(super) fn view(chrome: Signal<Chrome>, scheme: Signal<Look>) -> impl View {
    show(
        bind(move |rt| chrome.with(rt, |c| c.opening)),
        move || delayed(scheme),
        || vstack(()).display_none(),
    )
    .shrink(0.0)
}

fn delayed(scheme: Signal<Look>) -> impl View {
    component(move |cx| {
        let due = cx.signal(false);
        cx.spawn(
            async { tokio::time::sleep(SKELETON_AFTER).await },
            move |cx, ()| due.set(cx, true),
        );
        show(
            bind(move |rt| due.get(rt)),
            move || skeleton(scheme),
            || vstack(()).h(0.0),
        )
    })
}

fn skeleton(scheme: Signal<Look>) -> impl View {
    let bar = move |width: f32, height: f32| {
        vstack(())
            .w_full()
            .max_w(width)
            .h(height)
            .shrink(0.0)
            .rounded(6.0)
            .bg(tone(scheme, |p| p.raised))
    };
    vstack(
        vstack((
            text("Loading chat").text_color(tone(scheme, |p| p.muted)),
            hstack((spacer(), bar(220.0, 36.0))),
            bar(120.0, 12.0),
            bar(440.0, 12.0),
            bar(360.0, 12.0),
            bar(260.0, 12.0),
        ))
        .gap(12.0)
        .w_full()
        .max_w(conversation_width()),
    )
    .items_center()
    .px(20.0)
    .pt(32.0)
}
