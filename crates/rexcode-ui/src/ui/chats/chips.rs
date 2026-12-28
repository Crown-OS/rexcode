//! Project files attached to a draft. An attachment is a Markdown link written
//! into the text itself, `[@name](encoded/path)`, the form `@` completion
//! writes. So it is sent, queued and saved as part of the message, and a chip
//! is only a view of it. No file is read here.

use std::ops::Range;

use crownui::prelude::*;

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, file_links};
use super::file_mentions::Completion;

/// The most chips shown for one draft.
const MAX_CHIPS: usize = 32;
/// Links further into a draft than this get no chip. The text is kept whole.
const MAX_SCANNED: usize = 128 * 1024;

/// The path a destination spells, if it is written as completion writes it and
/// stays inside the project.
fn decode(destination: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(destination.len());
    let mut chars = destination.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let high = chars.next()?.to_digit(16)?;
            let low = chars.next()?.to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else if c.is_alphanumeric() || "/._-".contains(c) {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            return None;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let inside = !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."));
    inside.then_some(path)
}

/// Where each attachment link is in `draft`, with its path. Code, images and
/// escaped brackets are not links.
fn links(draft: &str) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    // Most drafts have none, and this runs on every keystroke.
    let source = &draft[..draft.floor_char_boundary(MAX_SCANNED)];
    if !source.contains("[@") {
        return found;
    }
    // Both parts of a link are slices of `source`.
    let offset = |part: &str| part.as_ptr() as usize - source.as_ptr() as usize;
    let mut budget = 1024;
    file_links::prose(source, |paragraph| {
        file_links::scan(paragraph, &mut budget, &mut |label, destination| {
            let label_end = offset(label) + label.len();
            let start = offset(destination);
            let end = start + destination.len();
            // No angle brackets or title.
            if label.starts_with('@')
                && start == label_end + 2
                && source[end..].starts_with(')')
                && let Some(path) = decode(destination)
            {
                found.push((offset(label) - 1..end + 1, path));
            }
            true
        })
    });
    found
}

/// The files `draft` attaches, in order, each once.
pub(in crate::ui) fn attached(draft: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for (_, path) in links(draft) {
        if paths.len() < MAX_CHIPS && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// `draft` without any link to `path`, and without the space each one leaves.
pub(in crate::ui) fn without(draft: &str, path: &str) -> String {
    let mut next = draft.to_owned();
    // From the end, so that earlier places stay where they were found.
    for (mut range, _) in links(draft).into_iter().rev().filter(|l| l.1 == path) {
        let before = next[..range.start].chars().next_back();
        let after = next[range.end..].chars().next();
        if after == Some(' ') && before.is_none_or(char::is_whitespace) {
            range.end += 1;
        } else if after.is_none() && before == Some(' ') {
            range.start -= 1;
        }
        next.replace_range(range, "");
    }
    next
}

/// `draft` with an `@` at its end to complete, unless that would be inside a
/// code fence, where no file list opens.
fn with_mention(draft: &str) -> Option<String> {
    let fences = draft
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    let space = if draft.is_empty() || draft.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    (fences % 2 == 0).then(|| format!("{draft}{space}@"))
}

/// One chip per path, to open the file or take it off. `place` tells the chips
/// of different fields apart.
pub(in crate::ui) fn row(
    app: &App,
    paths: Vec<String>,
    place: &str,
    locked: impl Fn(&mut Runtime) -> bool + Clone + 'static,
    remove: impl Fn(&mut Cx, &str) + Clone + 'static,
) -> AnyView {
    if paths.is_empty() {
        return vstack(()).display_none().boxed();
    }
    let scheme = app.ui.scheme;
    let chips: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let open = app.clone();
            let opened = path.clone();
            let remove = remove.clone();
            let locked = locked.clone();
            hstack((
                button(path.clone())
                    .label(format!("Open attached file {path}{place}"))
                    .text_size(sized(12.0))
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        open.act(cx, |controller| file_links::open(controller, &opened));
                    }),
                button("×")
                    .label(format!("Remove attached file {path}{place}"))
                    .text_size(sized(12.0))
                    .bg(tone(scheme, |p| p.raised))
                    .disabled(bind(locked))
                    .when_disabled(|style| style.opacity(0.45))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        remove(cx, &path);
                    }),
            ))
            .gap(2.0)
        })
        .collect();
    hstack(chips).flex_row().flex_wrap().gap(6.0).boxed()
}

/// The chips of the selected chat's draft.
pub(super) fn draft(app: App, completion: Completion) -> impl View {
    let ui = app.ui;
    keyed(
        move |rt| ui.draft.with(rt, |draft| attached(draft)),
        move |_, paths| {
            let edit = app.clone();
            row(
                &app,
                paths,
                "",
                move |rt| ui.chrome.with(rt, |c| c.sending),
                move |cx, path| {
                    let next = ui.draft.with_untracked(cx, |draft| without(draft, path));
                    edit.act(cx, |controller| controller.set_draft(next));
                    // Built again, the text area has the keyboard back.
                    completion.generation.update(cx, |g| *g = g.wrapping_add(1));
                },
            )
        },
    )
    .flex_col()
    .items_stretch()
    .shrink(0.0)
}

/// A button that starts an `@` in the draft, which opens the project file list.
pub(super) fn add(app: App, completion: Completion) -> impl View {
    let ui = app.ui;
    button("Attach file")
        .bg(tone(ui.scheme, |p| p.raised))
        .disabled(bind(move |rt| ui.chrome.with(rt, |c| c.sending)))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, event| {
            event.stop_propagation();
            if let Some(next) = ui.draft.with_untracked(cx, |draft| with_mention(draft)) {
                app.act(cx, |controller| controller.set_draft(next));
                completion.generation.update(cx, |g| *g = g.wrapping_add(1));
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_written_like_mentions_are_attachments() {
        let draft = "[@a b](docs/a%20b.md) [@Makefile](Makefile) [@again](Makefile)\n\
                     [web](src/lib.rs) ![@image](i.png) \\[@escaped](e.rs) `[@code](c.rs)`\n\
                     ```\n[@fenced](f.rs)\n```\n\
                     [@url](https://x.dev/a) [@up](../a) [@root](/etc/passwd) [@enc](%2E%2E/a)\n\
                     [@angled](<g.rs>) [@titled](h.rs \"t\") [@é](é.rs)";
        assert_eq!(attached(draft), ["docs/a b.md", "Makefile", "é.rs"]);
        let many: String = (0..50).map(|n| format!("[@f](f{n}) ")).collect();
        assert_eq!(attached(&many).len(), MAX_CHIPS);
    }

    #[test]
    fn removing_takes_every_link_to_a_path_and_keeps_the_formatting() {
        for (draft, left) in [
            ("[@a](a) ", ""),
            ("see [@a](a) now", "see now"),
            ("see [@a](a)", "see"),
            ("[@a](a) [@b](b) [@a](a) ", "[@b](b) "),
            ("- é\n  [@a](a), **bold**\n", "- é\n  , **bold**\n"),
            ("`[@a](a)` [@a](a)", "`[@a](a)`"),
        ] {
            assert_eq!(without(draft, "a"), left, "{draft}");
        }
    }

    #[test]
    fn attaching_starts_a_new_word_outside_fences() {
        assert_eq!(with_mention("").as_deref(), Some("@"));
        assert_eq!(with_mention("see").as_deref(), Some("see @"));
        assert_eq!(with_mention("see\n").as_deref(), Some("see\n@"));
        assert_eq!(with_mention("```\ncode"), None);
    }
}
