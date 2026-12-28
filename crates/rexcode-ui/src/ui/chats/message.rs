//! The workspace layout of a transcript row: a person's words in a bubble at
//! the right, a reply as unframed prose.

use crownui::prelude::*;

use super::find::Find;
use crate::present::{EntryKey, Speaker};
use crate::ui::theme::typography::conversation_width;
use crate::ui::theme::{self, Look};

/// The widest a bubble grows, as a fraction of the conversation.
const BUBBLE_SHARE: f32 = 0.8;
const BUBBLE_RADIUS: f32 = 16.0;
const BORDER: f32 = 1.0;
/// The space between the blocks of one message.
const BLOCK_GAP: f32 = 8.0;
/// The space between messages.
const TURN_GAP: f32 = 16.0;

/// Lays out one message. `body` is its words and `extras` what hangs below them.
pub(super) fn row<B: View, E: ViewSeq>(
    scheme: Signal<Look>,
    find: Find,
    key: EntryKey,
    speaker: Speaker,
    body: B,
    extras: E,
) -> impl View + use<B, E> {
    let mine = speaker == Speaker::You;
    let (pad_x, pad_y) = padding(speaker);
    let current = find.border(key);
    let card = vstack(body)
        .items_stretch()
        .px(pad_x)
        .py(pad_y)
        .rounded(BUBBLE_RADIUS)
        // Always present, so that finding a match does not move the text.
        .border(BORDER)
        .border_color(bind(move |rt| {
            let palette = theme::palette(scheme.get(rt));
            let color = current(rt);
            if color != palette.border {
                color
            } else {
                fill(&palette, speaker)
            }
        }))
        .bg(bind(move |rt| {
            fill(&theme::palette(scheme.get(rt)), speaker)
        }))
        .text_color(bind(move |rt| theme::palette(scheme.get(rt)).text));
    let column = vstack((card, extras)).gap(BLOCK_GAP);
    let column = if mine {
        column.items_end().self_end().w_frac(BUBBLE_SHARE)
    } else {
        column.items_stretch().w_full()
    };
    vstack(
        vstack(column)
            .items_stretch()
            .w_full()
            .max_w(conversation_width()),
    )
    .items_center()
    .pb(TURN_GAP)
}

fn fill(palette: &theme::Palette, speaker: Speaker) -> Color {
    match speaker {
        Speaker::You => palette.own,
        Speaker::Assistant => palette.surface,
        Speaker::Notice => palette.warning,
    }
}

/// The space inside the border, which counts towards Zeron's 16 by 10.
fn padding(speaker: Speaker) -> (f32, f32) {
    match speaker {
        Speaker::You | Speaker::Notice => (16.0 - BORDER, 10.0 - BORDER),
        Speaker::Assistant => (0.0, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bubbles_are_padded() {
        assert_eq!(padding(Speaker::You), (15.0, 9.0));
        assert_eq!(padding(Speaker::Notice), (15.0, 9.0));
        assert_eq!(padding(Speaker::Assistant), (0.0, 0.0));
    }
}
