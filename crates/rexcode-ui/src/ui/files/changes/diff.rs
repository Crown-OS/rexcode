//! The open change's diff, unified or side by side, with its line counts and
//! the controls that step between changed files and hunks.
//!
//! Rows have one height, so that only those in view are mounted and a hunk can
//! be scrolled to exactly. One horizontal offset applies to every mounted row.
//!
//! Code is coloured by a small lexer. The state each line starts in is found
//! once per diff and layout; only mounted rows are split into coloured runs.

use crate::ui::theme::typography::{code_font, code_size, sized};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use crownui::prelude::*;

use super::super::super::theme::{self, Look, tone};
use super::comments::{self, ROW_HEIGHT, Shown};
use super::{Item, Line, LineKind, Local, line_color, request};
use crate::ui::{App, table};

/// The most coloured runs, and so text nodes, in one line of code.
const MAX_SPANS: usize = 48;

/// One displayed row.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// Spans the whole width.
    Full(Line),
    /// The old and new sides of a side by side diff.
    Pair(Option<Line>, Option<Line>),
}

#[derive(Debug)]
struct Language {
    extensions: &'static str,
    keywords: &'static str,
    line_comment: &'static str,
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    /// Quotes whose strings may run over several lines.
    multiline: &'static str,
    /// Shell and configuration files: `#` and quotes only open something at
    /// the start of a word, and capitals and calls mean nothing.
    words: bool,
}

const C_BLOCK: Option<(&str, &str)> = Some(("/*", "*/"));

static LANGUAGES: [Language; 8] = [
    Language {
        extensions: "rs",
        keywords: "as async await break const continue crate dyn else enum extern false fn for if \
                   impl in let loop match mod move mut pub ref return self Self static struct super \
                   trait true type unsafe use where while",
        line_comment: "//",
        block_comment: C_BLOCK,
        quotes: "\"",
        multiline: "\"",
        words: false,
    },
    Language {
        extensions: "js jsx mjs cjs ts tsx mts cts",
        keywords: "as async await break case catch class const continue default delete do else enum \
                   export extends false finally for from function if import in instanceof interface \
                   let new null of return static super switch this throw true try type typeof \
                   undefined var void while yield",
        line_comment: "//",
        block_comment: C_BLOCK,
        quotes: "\"'`",
        multiline: "`",
        words: false,
    },
    Language {
        extensions: "py pyi",
        keywords: "and as assert async await break class continue def del elif else except False \
                   finally for from global if import in is lambda None nonlocal not or pass raise \
                   return True try while with yield",
        line_comment: "#",
        block_comment: None,
        quotes: "\"'",
        multiline: "",
        words: false,
    },
    Language {
        extensions: "go",
        keywords: "break case chan const continue default defer else fallthrough false for func go \
                   goto if import interface map nil package range return select struct switch true \
                   type var",
        line_comment: "//",
        block_comment: C_BLOCK,
        quotes: "\"'`",
        multiline: "`",
        words: false,
    },
    Language {
        extensions: "c h cc cpp cxx hpp java",
        keywords: "auto bool break case catch char class const continue default delete do double \
                   else enum extends extern false final float for if implements import inline int \
                   interface long namespace new null nullptr private protected public return short \
                   signed sizeof static struct switch template this throw true try typedef union \
                   unsigned using virtual void volatile while",
        line_comment: "//",
        block_comment: C_BLOCK,
        quotes: "\"'",
        multiline: "",
        words: false,
    },
    Language {
        extensions: "sh bash zsh",
        keywords: "case do done elif else esac export fi for function if in local return then until \
                   while",
        line_comment: "#",
        block_comment: None,
        quotes: "\"'",
        multiline: "\"'",
        words: true,
    },
    Language {
        extensions: "toml yaml yml",
        keywords: "true false null",
        line_comment: "#",
        block_comment: None,
        quotes: "\"'",
        multiline: "",
        words: true,
    },
    Language {
        extensions: "json",
        keywords: "true false null",
        line_comment: "",
        block_comment: None,
        quotes: "\"",
        multiline: "",
        words: false,
    },
];

fn language(path: &Path) -> Option<&'static Language> {
    let extension = path.extension()?.to_str()?;
    LANGUAGES.iter().find(|language| {
        language
            .extensions
            .split(' ')
            .any(|known| known.eq_ignore_ascii_case(extension))
    })
}

/// What a line starts or ends inside.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Code,
    Comment,
    Text(u8),
    /// A Python string in three quotes.
    Triple(u8),
    /// A Rust raw string closed by a quote and this many `#`.
    Raw(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Plain,
    Keyword,
    Type,
    Function,
    Number,
    Text,
    Comment,
}

/// The end of the string opened before `from`, if it closes on this line.
fn closing(line: &[u8], from: usize, close: &[u8], escapes: bool) -> Option<usize> {
    let mut at = from;
    while at < line.len() {
        if escapes && line[at] == b'\\' {
            at += 2;
        } else if line[at..].starts_with(close) {
            return Some(at + close.len());
        } else {
            at += 1;
        }
    }
    None
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// Reports the coloured tokens of `line`, and returns the state it ends in.
/// Every reported range starts and ends on a character boundary.
fn lex(
    language: &Language,
    mut state: State,
    line: &str,
    mut emit: impl FnMut(Range<usize>, Class),
) -> State {
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let rest = &bytes[at..];
        let byte = rest[0];
        let boundary = start == 0 || bytes[start - 1].is_ascii_whitespace();
        // What the token opens, and where its content begins.
        if state == State::Code {
            if !language.line_comment.is_empty()
                && rest.starts_with(language.line_comment.as_bytes())
                && (!language.words || boundary)
            {
                emit(start..bytes.len(), Class::Comment);
                break;
            }
            if let Some((open, _)) = language.block_comment
                && rest.starts_with(open.as_bytes())
            {
                state = State::Comment;
                at += open.len();
            } else if language.extensions.starts_with("py")
                && (rest.starts_with(b"\"\"\"") || rest.starts_with(b"'''"))
            {
                state = State::Triple(byte);
                at += 3;
            } else if language.quotes.as_bytes().contains(&byte)
                && !(language.words && start > 0 && is_word(bytes[start - 1]))
            {
                state = State::Text(byte);
                at += 1;
            } else if language.extensions == "rs" && byte == b'\'' {
                // A character, unless it is a lifetime.
                let mut chars = line[at + 1..].chars();
                let escaped = chars.next() == Some('\\');
                if (escaped || chars.next() == Some('\''))
                    && let Some(end) = closing(bytes, at + 1, b"'", true)
                {
                    emit(start..end, Class::Text);
                    at = end;
                } else {
                    at += 1;
                }
                continue;
            } else if is_word(byte) {
                let number = byte.is_ascii_digit();
                at += 1;
                while at < bytes.len()
                    && (is_word(bytes[at])
                        || number
                            && bytes[at] == b'.'
                            && bytes.get(at + 1).is_some_and(u8::is_ascii_digit))
                {
                    at += 1;
                }
                let word = &line[start..at];
                let hashes = bytes[at..].iter().take_while(|b| **b == b'#').count();
                if language.extensions == "rs"
                    && matches!(word, "r" | "br" | "cr")
                    && bytes.get(at + hashes) == Some(&b'"')
                {
                    state = State::Raw(u8::try_from(hashes).unwrap_or(u8::MAX));
                    at += hashes + 1;
                } else {
                    let class = if number {
                        Class::Number
                    } else if language.keywords.split(' ').any(|keyword| keyword == word) {
                        Class::Keyword
                    } else if language.words {
                        Class::Plain
                    } else if byte.is_ascii_uppercase() {
                        Class::Type
                    } else if bytes.get(at) == Some(&b'(') {
                        Class::Function
                    } else {
                        Class::Plain
                    };
                    if class != Class::Plain {
                        emit(start..at, class);
                    }
                    continue;
                }
            } else {
                at += 1;
                continue;
            }
        }
        // Inside a comment or string, from `at`.
        let (end, class) = match state {
            State::Code => continue,
            State::Comment => {
                let close = language.block_comment.map_or("*/", |(_, close)| close);
                (closing(bytes, at, close.as_bytes(), false), Class::Comment)
            }
            State::Text(quote) => {
                let literal = quote == b'`' && language.extensions == "go"
                    || quote == b'\'' && language.words;
                (closing(bytes, at, &[quote], !literal), Class::Text)
            }
            State::Triple(quote) => (closing(bytes, at, &[quote; 3], true), Class::Text),
            State::Raw(hashes) => {
                let mut close = vec![b'#'; usize::from(hashes) + 1];
                close[0] = b'"';
                (closing(bytes, at, &close, false), Class::Text)
            }
        };
        at = end.unwrap_or(bytes.len());
        emit(start..at, class);
        if end.is_some() {
            state = State::Code;
        }
    }
    match state {
        State::Text(quote) if !language.multiline.as_bytes().contains(&quote) => State::Code,
        state => state,
    }
}

/// The runs covering all of `text`, a diff line with its one column prefix.
/// Runs do not end in whitespace, which text layout may not measure; it starts
/// the following run instead.
fn spans(language: &Language, state: State, text: &str) -> Vec<(Range<usize>, Class)> {
    fn push(runs: &mut Vec<(Range<usize>, Class)>, text: &str, end: usize, class: Class) {
        let done = runs.last().map_or(0, |run| run.0.end);
        if end <= done {
            return;
        }
        let end = done + text[done..end].trim_end().len();
        if end == done {
            return;
        }
        let room = runs.len() + 1 < MAX_SPANS;
        match runs.last_mut() {
            Some(last) if last.1 == class => last.0.end = end,
            _ if room => runs.push((done..end, class)),
            // Full: the rest of the line is added as one plain run.
            _ => {}
        }
    }
    let prefix = text.chars().next().map_or(0, char::len_utf8);
    let mut runs = Vec::new();
    lex(language, state, &text[prefix..], |range, class| {
        if runs.len() + 1 < MAX_SPANS {
            push(&mut runs, text, prefix + range.start, Class::Plain);
            push(&mut runs, text, prefix + range.end, class);
        }
    });
    let done = runs.last().map_or(0, |run| run.0.end);
    if done < text.len() {
        runs.push((done..text.len(), Class::Plain));
    }
    runs
}

/// Whether `line` is code from one side or both. Headers, notes and combined
/// diffs, which have no line numbers, are not.
fn is_code(line: &Line) -> bool {
    line.old.is_some() || line.new.is_some()
}

/// The states each row's old and new code start in. A hunk is taken to start
/// outside any comment or string, as what precedes it is not in the patch.
fn states(rows: &[Row], language: Option<&Language>) -> Vec<[State; 2]> {
    let Some(language) = language else {
        return Vec::new();
    };
    let mut running = [State::Code; 2];
    let advance = |state: State, line: &Line| {
        let prefix = line.text.chars().next().map_or(0, char::len_utf8);
        lex(language, state, &line.text[prefix..], |_, _| {})
    };
    rows.iter()
        .map(|row| {
            let mut start = running;
            match row {
                Row::Full(line) if is_code(line) => {
                    // An unchanged line shows the new side's state.
                    if line.new.is_none() {
                        start = [running[0]; 2];
                    } else {
                        start = [running[1]; 2];
                    }
                    if line.old.is_some() {
                        running[0] = advance(running[0], line);
                    }
                    if line.new.is_some() {
                        running[1] = advance(running[1], line);
                    }
                }
                Row::Full(line) => {
                    if matches!(line.kind, LineKind::Hunk | LineKind::File) {
                        running = [State::Code; 2];
                    }
                }
                Row::Pair(old, new) => {
                    for (side, line) in [old, new].into_iter().enumerate() {
                        if let Some(line) = line.as_ref().filter(|line| is_code(line)) {
                            running[side] = advance(running[side], line);
                        }
                    }
                }
            }
            start
        })
        .collect()
}

/// The hunk last scrolled to, and where that left the scroll position. Near the
/// end of a diff a hunk cannot reach the top, so the offset alone cannot say
/// which one was chosen.
type Jump = Option<(usize, f32)>;

/// Lays `lines` out as rows. Side by side, each run of removed lines is paired
/// with the added lines that follow it. Combined (conflict) diffs have no line
/// numbers to place their lines by, so those stay full width.
fn arrange(lines: &[Line], split: bool) -> Vec<Row> {
    if !split {
        return lines.iter().cloned().map(Row::Full).collect();
    }
    let mut rows = Vec::with_capacity(lines.len());
    let (mut removed, mut added, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    for line in lines {
        match line.kind {
            LineKind::Removed if line.old.is_some() => {
                if !added.is_empty() {
                    flush(&mut rows, &mut removed, &mut added, &mut notes);
                }
                removed.push(line);
            }
            LineKind::Added if line.new.is_some() => added.push(line),
            // "No newline at end of file" may sit between the two runs.
            LineKind::Note if !removed.is_empty() || !added.is_empty() => notes.push(line),
            kind => {
                flush(&mut rows, &mut removed, &mut added, &mut notes);
                rows.push(if kind == LineKind::Context && line.old.is_some() {
                    Row::Pair(Some(line.clone()), Some(line.clone()))
                } else {
                    Row::Full(line.clone())
                });
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added, &mut notes);
    rows
}

fn flush(
    rows: &mut Vec<Row>,
    removed: &mut Vec<&Line>,
    added: &mut Vec<&Line>,
    notes: &mut Vec<&Line>,
) {
    for index in 0..removed.len().max(added.len()) {
        let side = |run: &[&Line]| run.get(index).map(|&line| line.clone());
        rows.push(Row::Pair(side(removed), side(added)));
    }
    removed.clear();
    added.clear();
    rows.extend(notes.drain(..).cloned().map(Row::Full));
}

/// The row of each hunk header.
fn hunk_rows(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| matches!(row, Row::Full(line) if line.kind == LineKind::Hunk))
        .map(|(index, _)| index)
        .collect()
}

/// Added and removed lines.
fn counts(lines: &[Line]) -> (usize, usize) {
    lines
        .iter()
        .fold((0, 0), |(added, removed), line| match line.kind {
            LineKind::Added => (added + 1, removed),
            LineKind::Removed => (added, removed + 1),
            _ => (added, removed),
        })
}

fn top(row: usize) -> f32 {
    row as f32 * ROW_HEIGHT
}

/// The jump, if the view has not been scrolled since.
fn held(jump: Jump, offset: f32) -> Option<usize> {
    jump.filter(|(_, at)| (at - offset).abs() < 0.5)
        .map(|(hunk, _)| hunk)
}

/// The hunk that "next" or "previous" leads to, if there is one.
fn target(hunks: &[usize], jump: Jump, offset: f32, forward: bool) -> Option<usize> {
    match (held(jump, offset), forward) {
        (Some(hunk), true) => Some(hunk + 1).filter(|next| *next < hunks.len()),
        (Some(hunk), false) => hunk.checked_sub(1),
        (None, true) => hunks.iter().position(|&row| top(row) > offset + 0.5),
        (None, false) => hunks.iter().rposition(|&row| top(row) < offset - 0.5),
    }
}

/// The hunk being looked at.
fn current(hunks: &[usize], jump: Jump, offset: f32) -> usize {
    held(jump, offset).unwrap_or_else(|| {
        hunks
            .partition_point(|&row| top(row) <= offset + 0.5)
            .saturating_sub(1)
    })
}

/// Where `open` is in the list of changes.
fn position(items: &[Item], open: Option<&Item>) -> Option<usize> {
    let open = open?;
    items
        .iter()
        .position(|i| i.section == open.section && i.path == open.path)
}

/// The change before or after the open one.
fn neighbour(items: &[Item], open: Option<&Item>, forward: bool) -> Option<usize> {
    let at = position(items, open)?;
    if forward {
        Some(at + 1).filter(|next| *next < items.len())
    } else {
        at.checked_sub(1)
    }
}

// Compute once per file, never on scroll. The gutter is outside the code.
fn content_width(lines: &[Line], split: bool) -> f32 {
    let columns = lines
        .iter()
        .map(|line| {
            line.text
                .chars()
                .chain(line.context.chars())
                .map(|c| if c == '\t' { 8 } else { table::units(c) })
                .sum::<usize>()
        })
        .max()
        .unwrap_or_default();
    if columns == 0 {
        return 0.0;
    }
    let width = columns.min(8192) as f32 * 10.0;
    if split {
        2.0 * (width + 80.0)
    } else {
        width + 132.0
    }
}

#[derive(Clone, Copy)]
struct Pane {
    totals: Signal<(usize, usize)>,
    rows: Signal<Vec<Row>>,
    language: Signal<Option<&'static Language>>,
    /// Parallel to `rows`; empty for an unknown language.
    states: Signal<Vec<[State; 2]>>,
    count: Signal<usize>,
    revision: Signal<u64>,
    hunks: Signal<Vec<usize>>,
    /// Where each hunk is in the list, counted in rows, comments included.
    places: Signal<Vec<usize>>,
    /// The rows with the comments between them.
    shown: Signal<Vec<Shown>>,
    jump: Signal<Jump>,
    handle: ScrollHandle,
}

/// What a row needs to open a comment.
#[derive(Clone, Copy)]
struct Commenting {
    local: Local,
    state: comments::State,
}

pub(super) fn view(app: App, local: Local) -> impl View {
    let ui = app.ui;
    component(move |cx| {
        let split = cx.signal(false);
        let horizontal = ScrollHandle::new(cx);
        let width = cx.signal(0.0);
        let pane = Pane {
            totals: cx.signal((0, 0)),
            rows: cx.signal(Vec::new()),
            language: cx.signal(None),
            states: cx.signal(Vec::new()),
            count: cx.signal(0),
            revision: cx.signal(0),
            hunks: cx.signal(Vec::new()),
            places: cx.signal(Vec::new()),
            shown: cx.signal(Vec::new()),
            jump: cx.signal(None),
            handle: ScrollHandle::new(cx),
        };
        let root = app
            .controller
            .borrow()
            .as_ref()
            .map(|c| c.files().root().to_owned())
            .unwrap_or_default();
        let commenting = Commenting {
            local,
            state: comments::State::new(cx, root),
        };
        // A new diff or layout starts at the top.
        cx.effect(move |rt| {
            let split = split.get(rt);
            let (rows, totals, extent) = local.lines.with(rt, |lines| {
                (
                    arrange(lines, split),
                    counts(lines),
                    content_width(lines, split),
                )
            });
            // The lines are cleared whenever another change is chosen.
            let known = local.wanted.with_untracked(rt, |(_, item)| {
                item.as_ref().and_then(|item| language(&item.path))
            });
            pane.language.set(rt, known);
            pane.states.set(rt, states(&rows, known));
            pane.totals.set(rt, totals);
            width.set(rt, extent);
            horizontal.offset().set(rt, Vector::ZERO);
            pane.count.set(rt, rows.len());
            pane.hunks.set(rt, hunk_rows(&rows));
            pane.rows.set(rt, rows);
            pane.revision.update(rt, |n| *n = n.wrapping_add(1));
            pane.jump.set(rt, None);
            pane.handle.offset().set(rt, Vector::ZERO);
        });
        // Separate from the rows, which stay mounted as comments come and go.
        cx.effect(move |rt| {
            let revision = pane.revision.get(rt);
            commenting.state.changed.get(rt);
            let attached = commenting.state.attached(rt, local, revision);
            let hunks = pane.hunks.with_untracked(rt, Clone::clone);
            let (shown, places) = pane.rows.with_untracked(rt, |rows| {
                comments::interleave(rows.iter().map(indices), revision, &attached, &hunks)
            });
            pane.places.set(rt, places);
            pane.shown.set(rt, shown);
        });
        let list = variable_list(
            pane.shown,
            Shown::key,
            ROW_HEIGHT,
            move |cx, item| match item.with_untracked(cx, Clone::clone) {
                Shown::Row { index, .. } => diff_row(cx, ui.scheme, pane, commenting, index),
                Shown::Composer { line, .. } => {
                    let place = pane.shown.with_untracked(cx, |shown| {
                        let above = shown
                            .iter()
                            .take_while(|s| !matches!(s, Shown::Composer { .. }));
                        above.map(Shown::rows).sum()
                    });
                    let stale = line.is_none();
                    comments::composer(
                        ui.scheme,
                        local,
                        commenting.state,
                        stale,
                        place,
                        pane.handle,
                    )
                    .boxed()
                }
                Shown::Comment {
                    id, title, body, ..
                } => comments::comment(ui.scheme, commenting.state, id, title, body).boxed(),
            },
        )
        .scroll_handle(pane.handle)
        .min_w(bind(move |rt| width.get(rt)))
        .flex_1()
        .min_h(0.0);
        let list = scroll_view(list)
            .flex_col()
            .items_stretch()
            .min_w(0.0)
            .scroll_handle(horizontal)
            .on_wheel(move |cx, event| {
                if let Some(distance) = table::shift_pan(event.modifiers.shift_key, event.delta)
                    && table::pan(cx, horizontal, distance)
                {
                    event.prevent_default();
                }
            })
            .flex_1()
            .min_h(0.0);

        vstack((
            text(bind(move |rt| {
                local.wanted.with(rt, |(_, item)| {
                    item.as_ref()
                        .map_or_else(String::new, |i| i.label.to_string())
                })
            }))
            .font_semibold()
            .truncate(),
            hstack((
                file_button(ui.scheme, local, "Previous File", false),
                file_button(ui.scheme, local, "Next File", true),
                hunk_button(ui.scheme, pane, "Previous Hunk", false),
                hunk_button(ui.scheme, pane, "Next Hunk", true),
                button(bind(move |rt| {
                    if split.get(rt) {
                        "Unified View".to_owned()
                    } else {
                        "Split View".to_owned()
                    }
                }))
                .bg(tone(ui.scheme, |p| p.raised))
                .on_click(move |cx, _| split.update(cx, |s| *s = !*s)),
            ))
            .gap(8.0),
            text(bind(move |rt| summary(rt, local, pane)))
                .text_size(sized(12.0))
                .truncate(),
            text(bind(move |rt| local.diff_note.get(rt)))
                .text_size(sized(12.0))
                .text_color(tone(ui.scheme, |p| p.muted)),
            list,
        ))
        .items_stretch()
        .gap(6.0)
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .overflow_hidden()
    })
}

/// Which file and hunk are shown, and how many lines changed.
fn summary(rt: &mut Runtime, local: Local, pane: Pane) -> String {
    let open = local.wanted.with(rt, |(_, open)| open.clone());
    let file = local.items.with(rt, |items| {
        position(items, open.as_ref()).map(|at| format!("File {} of {}", at + 1, items.len()))
    });
    let mut parts: Vec<String> = file.into_iter().collect();
    let offset = pane.handle.offset().get(rt).y;
    let jump = pane.jump.get(rt);
    let hunk = pane.places.with(rt, |places| {
        (!places.is_empty()).then(|| (current(places, jump, offset), places.len()))
    });
    if let Some((at, total)) = hunk {
        let row = pane.hunks.with(rt, |hunks| hunks.get(at).copied());
        let mut label = format!("Hunk {} of {total}", at + 1);
        pane.rows.with(rt, |rows| {
            if let Some(Row::Full(line)) = row.and_then(|row| rows.get(row))
                && !line.context.is_empty()
            {
                label = format!("{label}: {}", line.context);
            }
        });
        parts.push(label);
    }
    let (added, removed) = pane.totals.get(rt);
    if pane.count.get(rt) != 0 {
        // Counted from the lines shown, which the note says if cut short.
        // Ahead of the hunk, whose long context may be cut off.
        parts.insert(parts.len().min(1), format!("+{added} −{removed}"));
    }
    parts.join(" · ")
}

fn file_button(
    scheme: Signal<Look>,
    local: Local,
    label: &'static str,
    forward: bool,
) -> impl View {
    let find = move |rt: &mut Runtime| {
        let open = local.wanted.with(rt, |(_, open)| open.clone());
        local.items.with(rt, |items| {
            neighbour(items, open.as_ref(), forward).and_then(|at| items.get(at).cloned())
        })
    };
    button(label)
        .bg(tone(scheme, |p| p.raised))
        .disabled(bind(move |rt| find(rt).is_none()))
        .on_click(move |cx, _| {
            if let Some(item) = find(cx) {
                let count = local.wanted.with_untracked(cx, |w| w.0);
                request(cx, local, count, Some(item));
            }
        })
}

fn hunk_button(scheme: Signal<Look>, pane: Pane, label: &'static str, forward: bool) -> impl View {
    let find = move |rt: &mut Runtime| {
        let offset = pane.handle.offset().get(rt).y;
        let jump = pane.jump.get(rt);
        pane.places.with(rt, |places| {
            target(places, jump, offset, forward)
                .and_then(|hunk| places.get(hunk).map(|&row| (hunk, row)))
        })
    };
    button(label)
        .bg(tone(scheme, |p| p.raised))
        .disabled(bind(move |rt| find(rt).is_none()))
        .on_click(move |cx, _| {
            if let Some((hunk, row)) = find(cx) {
                let x = pane.handle.offset().with_untracked(cx, |o| o.x);
                pane.handle.scroll_to_offset(cx, Vector::new(x, top(row)));
                let at = pane.handle.offset().with_untracked(cx, |o| o.y);
                pane.jump.set(cx, Some((hunk, at)));
            }
        })
}

fn syntax_color(look: Look, class: Class) -> Color {
    let dark = look.scheme == ColorScheme::Dark;
    let pick = |on_dark, on_light| rgb(if dark { on_dark } else { on_light });
    match class {
        Class::Plain => theme::palette(look).text,
        Class::Comment => theme::palette(look).muted,
        Class::Keyword => pick(0xc792ea, 0x8839ac),
        Class::Type => pick(0xffcb6b, 0x8a5a00),
        Class::Function => pick(0x82aaff, 0x2457c5),
        Class::Number => pick(0xf78c6c, 0xa8441b),
        Class::Text => pick(0xa5d68a, 0x2e6f1e),
    }
}

/// One line of code as a run of text per colour.
fn code(
    scheme: Signal<Look>,
    content: Arc<str>,
    language: Option<&Language>,
    state: State,
) -> impl View {
    let runs = match language {
        Some(language) => spans(language, state, &content),
        None => vec![(0..content.len(), Class::Plain)],
    };
    let runs: Vec<_> = runs
        .into_iter()
        .map(|(range, class)| {
            text(content[range].to_owned())
                .modifier(code_font())
                .text_size(code_size())
                .text_color(bind(move |rt| syntax_color(scheme.get(rt), class)))
                .shrink(0.0)
        })
        .collect();
    hstack(runs).min_w(0.0).overflow_hidden()
}

fn number(scheme: Signal<Look>, shown: String) -> impl View {
    text(shown)
        .modifier(code_font())
        .text_size(code_size())
        .text_color(tone(scheme, |p| p.muted))
        .shrink(0.0)
}

fn digits(n: Option<u32>) -> String {
    n.map_or_else(String::new, |n| n.to_string())
}

/// Both line numbers, or on a hunk header its place among the hunks.
fn gutter(line: &Line, hunk: Option<usize>) -> String {
    match hunk {
        Some(hunk) => format!("{:>11}", format!("Hunk {}", hunk + 1)),
        None => format!("{:>5} {:>5}", digits(line.old), digits(line.new)),
    }
}

/// The [`Line::index`] of what a row shows.
fn indices(row: &Row) -> [Option<usize>; 2] {
    let index = |line: &Option<Line>| line.as_ref().map(|l| l.index);
    match row {
        Row::Full(line) => [Some(line.index), None],
        // An unchanged line is on both sides.
        Row::Pair(old, new) if old == new => [index(new), None],
        Row::Pair(old, new) => [index(old), index(new)],
    }
}

fn diff_row(
    cx: &mut Cx,
    scheme: Signal<Look>,
    pane: Pane,
    commenting: Commenting,
    index: usize,
) -> AnyView {
    let known = pane.language.with_untracked(cx, |language| *language);
    let start = pane
        .states
        .with_untracked(cx, |states| states.get(index).copied())
        .unwrap_or_default();
    match pane
        .rows
        .with_untracked(cx, |rows| rows.get(index).cloned())
    {
        Some(Row::Full(line)) => {
            let hunk = pane
                .hunks
                .with_untracked(cx, |hunks| hunks.binary_search(&index).ok());
            full_row(scheme, commenting, line, hunk, known, start[0]).boxed()
        }
        Some(Row::Pair(old, new)) => {
            // An unchanged line is commented on from its new side only.
            let old_commenting = (old != new).then_some(commenting);
            hstack((
                half(scheme, old_commenting, old, false, known, start[0]),
                half(scheme, Some(commenting), new, true, known, start[1]),
            ))
            .items_stretch()
            .gap(2.0)
            .h(ROW_HEIGHT)
            .boxed()
        }
        None => vstack(()).h(ROW_HEIGHT).boxed(),
    }
}

/// Line numbers, which on a line of code open a comment on it.
fn line_gutter(
    scheme: Signal<Look>,
    commenting: Option<Commenting>,
    line: Option<&Line>,
    shown: String,
) -> AnyView {
    let target = line.filter(|line| is_code(line)).zip(commenting);
    let Some((line, Commenting { local, state })) = target else {
        return number(scheme, shown).boxed();
    };
    let label = match (line.new, line.old) {
        (Some(new), _) => format!("Comment on line {new}"),
        (None, old) => format!("Comment on old line {}", digits(old)),
    };
    let (index, kind) = (line.index, line.kind);
    button(shown)
        .label(label)
        .modifier(code_font())
        .text_size(code_size())
        .text_color(tone(scheme, |p| p.muted))
        .bg(bind(move |rt| line_color(scheme.get(rt), kind)))
        .h(ROW_HEIGHT)
        .p(0.0)
        .shrink(0.0)
        .on_click(move |cx, _| state.open(cx, local, index))
        .boxed()
}

fn full_row(
    scheme: Signal<Look>,
    commenting: Commenting,
    line: Line,
    hunk: Option<usize>,
    language: Option<&Language>,
    state: State,
) -> impl View {
    let kind = line.kind;
    let numbers = gutter(&line, hunk);
    let language = language.filter(|_| is_code(&line));
    hstack((
        line_gutter(scheme, Some(commenting), Some(&line), numbers),
        code(scheme, line.text, language, state),
        text(line.context.to_string())
            .modifier(code_font())
            .text_size(code_size())
            .text_color(tone(scheme, |p| p.muted))
            .truncate()
            .min_w(0.0),
    ))
    .items_center()
    .gap(8.0)
    .px(6.0)
    .h(ROW_HEIGHT)
    .overflow_hidden()
    .bg(bind(move |rt| line_color(scheme.get(rt), kind)))
}

/// One side of a pair; blank where the other side has no counterpart.
fn half(
    scheme: Signal<Look>,
    commenting: Option<Commenting>,
    line: Option<Line>,
    new: bool,
    language: Option<&Language>,
    state: State,
) -> impl View {
    let kind = line.as_ref().map(|l| l.kind);
    let language = language.filter(|_| line.as_ref().is_some_and(is_code));
    let shown = line.as_ref().and_then(|l| if new { l.new } else { l.old });
    let numbers = line_gutter(
        scheme,
        commenting,
        line.as_ref(),
        format!("{:>5}", digits(shown)),
    );
    let content = line.map_or_else(|| Arc::from(""), |l| l.text);
    hstack((numbers, code(scheme, content, language, state)))
        .items_center()
        .gap(8.0)
        .px(6.0)
        .basis(0.0)
        .flex_1()
        .min_w(0.0)
        .overflow_hidden()
        .bg(bind(move |rt| {
            let look = scheme.get(rt);
            match kind {
                Some(kind) => line_color(look, kind),
                None => theme::palette(look).raised,
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::super::{STAGED, UNSTAGED, parse};
    use super::*;

    fn lang(name: &str) -> &'static Language {
        language(Path::new(name)).unwrap_or_else(|| panic!("missing language for {name}"))
    }

    /// The coloured runs, without the whitespace which may lead them.
    fn coloured<'a>(name: &str, state: State, text: &'a str) -> Vec<(&'a str, Class)> {
        spans(lang(name), state, text)
            .into_iter()
            .filter(|run| run.1 != Class::Plain)
            .map(|(range, class)| (text[range].trim_start(), class))
            .collect()
    }

    #[test]
    fn colours_code_by_the_files_language() {
        use Class::*;
        assert!(language(Path::new("notes")).is_none());
        assert!(language(Path::new("a.txt")).is_none());
        assert_eq!(
            coloured("a.RS", State::Code, "+let a: Vec<'a> = f('x', 1.5); // é"),
            [
                ("let", Keyword),
                ("Vec", Type),
                ("f", Function),
                ("'x'", Text),
                ("1.5", Number),
                ("// é", Comment),
            ]
        );
        assert_eq!(
            coloured("a.sh", State::Code, " echo ${#x} don't # why"),
            [("# why", Comment)]
        );
        assert_eq!(
            coloured("a.py", State::Code, "-x = 'a\\'b' # c"),
            [("'a\\'b'", Text), ("# c", Comment)]
        );
    }

    #[test]
    fn runs_cover_the_line_and_stay_bounded() {
        for text in [
            "",
            " ",
            "+    let é = \"ü\\",
            "-\t'",
            "+r#\"x",
            &"+a(1) ".repeat(200),
        ] {
            let runs = spans(lang("a.rs"), State::Code, text);
            assert!(runs.len() <= MAX_SPANS);
            let joined: String = runs.iter().map(|run| &text[run.0.clone()]).collect();
            assert_eq!(joined, text);
            for run in runs.iter().rev().skip(1) {
                assert!(!text[run.0.clone()].ends_with(char::is_whitespace));
            }
        }
    }

    #[test]
    fn carries_comments_and_strings_across_each_sides_lines() {
        let (lines, _) =
            parse(b"@@ -1,3 +1,3 @@\n /* a\n-old */\n+new\n end */\n@@ -9 +9 @@\n x\n");
        let known = Some(lang("a.rs"));
        let unified = states(&arrange(&lines, false), known);
        let comment = State::Comment;
        assert_eq!(unified[2][0], comment);
        assert_eq!(unified[3][0], comment);
        assert_eq!(unified[4][0], comment);
        // A new hunk starts afresh.
        assert_eq!(unified[6][0], State::Code);
        let split = states(&arrange(&lines, true), known);
        assert_eq!(split[2], [comment, comment]);
        // The old side closed its comment, the new side did not.
        assert_eq!(split[3], [State::Code, comment]);
        assert!(states(&arrange(&lines, true), None).is_empty());
    }

    #[test]
    fn follows_multiline_strings_only_where_allowed() {
        let end = |name, line| lex(lang(name), State::Code, line, |_, _| {});
        assert_eq!(end("a.rs", "r##\"a\"# "), State::Raw(2));
        assert_eq!(
            lex(lang("a.rs"), State::Raw(2), "\"## x", |_, _| {}),
            State::Code
        );
        assert_eq!(end("a.py", "\"\"\"doc"), State::Triple(b'"'));
        assert_eq!(end("a.js", "`a"), State::Text(b'`'));
        assert_eq!(end("a.js", "'a"), State::Code);
        assert_eq!(end("a.yaml", "a: it's"), State::Code);
    }

    #[test]
    fn labels_hunk_headers_in_the_gutter() {
        let (lines, _) = parse(b"@@ -7 +7 @@\n same\n");
        assert_eq!(gutter(&lines[0], Some(1)), "     Hunk 2");
        assert_eq!(gutter(&lines[1], None), "    7     7");
    }

    #[test]
    fn empty_files_drop_horizontal_overflow() {
        assert_eq!(content_width(&[], false), 0.0);
        assert_eq!(content_width(&[], true), 0.0);
    }

    fn sides(row: &Row) -> (Option<&str>, Option<&str>) {
        match row {
            Row::Full(line) => (Some(&line.text), None),
            Row::Pair(old, new) => (
                old.as_ref().map(|l| &*l.text),
                new.as_ref().map(|l| &*l.text),
            ),
        }
    }

    #[test]
    fn pairs_removed_with_added_lines_side_by_side() {
        let (lines, _) = parse(
            b"@@ -1,4 +1,5 @@\n same\n-a\n-b\n\\ No newline at end of file\n+c\n+d\n+e\n-f\n end\n",
        );
        let rows = arrange(&lines, true);
        let shown: Vec<_> = rows.iter().map(sides).collect();
        assert_eq!(
            shown,
            [
                (Some("@@ -1,4 +1,5 @@"), None),
                (Some(" same"), Some(" same")),
                (Some("-a"), Some("+c")),
                (Some("-b"), Some("+d")),
                (None, Some("+e")),
                (Some("\\ No newline at end of file"), None),
                (Some("-f"), None),
                (Some(" end"), Some(" end")),
            ]
        );
        assert_eq!(arrange(&lines, false).len(), lines.len());
        assert_eq!(counts(&lines), (3, 3));
    }

    #[test]
    fn keeps_combined_diffs_full_width() {
        let (lines, _) = parse(b"@@@ -1,1 -1,1 +1,2 @@@\n++one\n- two\n  both\n");
        let rows = arrange(&lines, true);
        assert!(rows.iter().all(|row| matches!(row, Row::Full(_))));
        assert_eq!(rows.len(), lines.len());
    }

    #[test]
    fn finds_hunks_in_either_layout() {
        let (lines, _) = parse(b"@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@\n-c\n+d\n");
        assert_eq!(hunk_rows(&arrange(&lines, false)), [0, 3]);
        assert_eq!(hunk_rows(&arrange(&lines, true)), [0, 2]);
    }

    #[test]
    fn steps_between_hunks_from_where_the_view_is() {
        let hunks = [0, 10, 20];
        assert_eq!(target(&hunks, None, 0.0, true), Some(1));
        assert_eq!(target(&hunks, None, 0.0, false), None);
        assert_eq!(target(&hunks, None, 250.0, false), Some(1));
        assert_eq!(target(&hunks, None, 250.0, true), Some(2));
        assert_eq!(current(&hunks, None, 250.0), 1);
        // The last hunks could not be scrolled to the top.
        let jump = Some((1, 100.0));
        assert_eq!(target(&hunks, jump, 100.0, true), Some(2));
        assert_eq!(current(&hunks, Some((2, 100.0)), 100.0), 2);
        assert_eq!(target(&hunks, Some((2, 100.0)), 100.0, true), None);
        // Scrolling since then forgets the jump.
        assert_eq!(target(&hunks, Some((2, 100.0)), 0.0, true), Some(1));
        assert_eq!(target(&[], None, 0.0, true), None);
    }

    #[test]
    fn steps_between_changed_files_without_wrapping() {
        let item = |section, path: &str| Item {
            section,
            path: path.into(),
            original: None,
            label: path.into(),
        };
        let items = [item(STAGED, "a"), item(UNSTAGED, "a")];
        assert_eq!(neighbour(&items, Some(&items[0]), true), Some(1));
        assert_eq!(neighbour(&items, Some(&items[1]), true), None);
        assert_eq!(neighbour(&items, Some(&items[1]), false), Some(0));
        assert_eq!(neighbour(&items, Some(&items[0]), false), None);
        assert_eq!(neighbour(&items, None, true), None);
    }
}
