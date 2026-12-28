//! Replying to one message. The quotation is one line at the start of the
//! draft, so it is saved, restored and sent exactly as the composer shows it.
//! Only the draft is read for it; received messages never route anything.

use crownui::prelude::*;

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, Signals};
use crate::model::split_message;
use crate::present::{Entry, Speaker};

const PREFIX: &str = "> Reply to ";
/// The most characters quoted from a message.
const EXCERPT: usize = 200;

/// The quotation at the start of a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Quotation {
    speaker: String,
    excerpt: String,
}

/// Splits `draft` into its quotation and what was written after it.
fn split(draft: &str) -> (Option<(&str, &str)>, &str) {
    let parsed = draft.strip_prefix(PREFIX).and_then(|rest| {
        let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
        let (speaker, excerpt) = line.split_once(": ")?;
        // The blank line keeps the written text out of the quotation.
        let body = match body.strip_prefix('\n') {
            Some(body) => body,
            None if body.is_empty() => body,
            None => return None,
        };
        matches!(speaker, "You" | "Assistant").then_some(((speaker, excerpt), body))
    });
    match parsed {
        Some((quotation, body)) => (Some(quotation), body),
        None => (None, draft),
    }
}

/// Characters that are invisible or reorder the text around them.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The start of `text` as one visible line. Reads no more than it keeps, apart
/// from the space and hidden characters it skips.
fn excerpt(text: &str) -> String {
    let mut line = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = count > 0;
        } else if !hidden(c) {
            if count + usize::from(space) >= EXCERPT {
                line.push('…');
                break;
            }
            if std::mem::take(&mut space) {
                line.push(' ');
                count += 1;
            }
            line.push(c);
            count += 1;
        }
    }
    line
}

/// `draft` replying to a message, in place of any earlier quotation. `None` if
/// there is nothing to quote.
fn quoting(draft: &str, speaker: Speaker, message: &str) -> Option<String> {
    let (name, said) = match speaker {
        // Quote what was written, not its own quotation or list of chats.
        Speaker::You => ("You", split(split_message(message).0).1),
        Speaker::Assistant => ("Assistant", message),
        Speaker::Notice => return None,
    };
    let quoted = excerpt(said);
    (!quoted.is_empty()).then(|| format!("{PREFIX}{name}: {quoted}\n\n{}", split(draft).1))
}

/// Changes the draft, then has the composer built again, which puts its caret
/// after the quotation and gives it the keyboard.
fn rewrite(
    cx: &mut Cx,
    app: &App,
    rebuild: Signal<u32>,
    change: impl FnOnce(&str) -> Option<String>,
) {
    // A message in flight clears the draft only if it is left as sent.
    if app.ui.chrome.with_untracked(cx, |c| c.sending) {
        return;
    }
    let Some(next) = app.ui.draft.with_untracked(cx, |draft| change(draft)) else {
        return;
    };
    app.act(cx, |controller| controller.set_draft(next));
    rebuild.update(cx, |n| *n = n.wrapping_add(1));
}

fn sending(ui: Signals) -> impl FnMut(&mut Runtime) -> bool {
    move |rt| ui.chrome.with(rt, |c| c.sending)
}

/// The button under a message.
pub(super) fn button_for(app: App, item: Signal<Entry>, rebuild: Signal<u32>) -> impl View {
    let ui = app.ui;
    button("Reply")
        .self_start()
        .text_size(sized(11.0))
        .bg(tone(
            ui.scheme,
            if ui.workspace {
                |p| p.surface
            } else {
                |p| p.raised
            },
        ))
        .text_color(tone(
            ui.scheme,
            if ui.workspace {
                |p| p.muted
            } else {
                |p| p.text
            },
        ))
        .disabled(bind(sending(ui)))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, event| {
            event.stop_propagation();
            let (speaker, text) =
                item.with_untracked(cx, |entry| (entry.speaker, entry.text.clone()));
            rewrite(cx, &app, rebuild, |draft| quoting(draft, speaker, &text));
        })
}

/// The quotation of the draft above the composer, with a way to drop it.
pub(super) fn quotation(app: App, rebuild: Signal<u32>) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| {
            ui.draft.with(rt, |draft| {
                split(draft).0.map(|(speaker, excerpt)| Quotation {
                    speaker: speaker.to_owned(),
                    excerpt: excerpt.to_owned(),
                })
            })
        },
        move |_, quoted| {
            let Some(Quotation { speaker, excerpt }) = quoted else {
                return vstack(()).display_none().boxed();
            };
            let app = app.clone();
            hstack((
                vstack((
                    text(format!("Replying to {speaker}"))
                        .text_size(sized(11.0))
                        .font_semibold(),
                    // An edited draft may hold more than was quoted.
                    text(self::excerpt(&excerpt))
                        .text_size(sized(12.0))
                        .text_color(tone(ui.scheme, |p| p.muted))
                        .line_clamp(2),
                ))
                .items_stretch()
                .flex_1()
                .min_w(0.0),
                button("Dismiss reply")
                    .text_size(sized(12.0))
                    .shrink(0.0)
                    .bg(tone(ui.scheme, |p| p.raised))
                    .disabled(bind(sending(ui)))
                    .when_disabled(|style| style.opacity(0.45))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        rewrite(cx, &app, rebuild, |draft| Some(split(draft).1.to_owned()));
                    }),
            ))
            .items_center()
            .gap(8.0)
            .mx(20.0)
            .p(8.0)
            .rounded(8.0)
            .border(1.0)
            .border_color(tone(ui.scheme, |p| p.border))
            .boxed()
        },
    )
    .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quotation_is_replaced_and_leaves_the_written_text() {
        let first = quoting("words", Speaker::Assistant, "one").unwrap_or_default();
        assert_eq!(first, "> Reply to Assistant: one\n\nwords");
        let second = quoting(&first, Speaker::You, "two").unwrap_or_default();
        assert_eq!(second, "> Reply to You: two\n\nwords");
        assert_eq!(split(&second), (Some(("You", "two")), "words"));
    }

    #[test]
    fn only_a_whole_leading_quotation_is_read() {
        for draft in [
            "",
            "plain",
            " > Reply to You: a",
            "> a quote of my own",
            "> Reply to Nobody: a",
            "> Reply to You: a\nno blank line",
        ] {
            assert_eq!(split(draft), (None, draft));
        }
        assert_eq!(split("> Reply to You: a"), (Some(("You", "a")), ""));
    }

    #[test]
    fn an_excerpt_is_one_bounded_visible_line() {
        assert_eq!(excerpt(" a\n\n> b\u{2028}c\u{202e}\0d "), "a > b cd");
        let long = "é".repeat(EXCERPT + 1);
        assert_eq!(excerpt(&long), format!("{}…", "é".repeat(EXCERPT)));
        assert_eq!(excerpt(&"é".repeat(EXCERPT)), "é".repeat(EXCERPT));
        assert_eq!(excerpt(&"a ".repeat(EXCERPT)).chars().count(), EXCERPT);
    }

    #[test]
    fn a_reply_quotes_only_what_was_said() {
        let sent = "> Reply to Assistant: old\n\nnew\n\nChats attached:\n\
            - [a](rexcode-chat:00000000000000000000000000000001)";
        assert_eq!(
            quoting("", Speaker::You, sent).as_deref(),
            Some("> Reply to You: new\n\n")
        );
        assert_eq!(quoting("", Speaker::Notice, "failed"), None);
        assert_eq!(quoting("kept", Speaker::Assistant, " \n "), None);
    }
}
