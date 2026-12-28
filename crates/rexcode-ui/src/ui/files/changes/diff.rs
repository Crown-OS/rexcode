//! The open change's diff, unified or side by side, with its line counts and
//! the controls that step between changed files and hunks.
//!
//! Rows have one height, so that only those in view are mounted and a hunk can
//! be scrolled to exactly. One horizontal offset applies to every mounted row.

use crate::ui::theme::typography::{code_font, sized};
use std::sync::Arc;

use crownui::prelude::*;

use super::super::super::theme::{self, Look, tone};
use super::{Item, Line, LineKind, Local, line_color, request};
use crate::ui::{App, table};

const ROW_HEIGHT: f32 = 20.0;

/// One displayed row.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// Spans the whole width.
    Full(Line),
    /// The old and new sides of a side by side diff.
    Pair(Option<Line>, Option<Line>),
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
    count: Signal<usize>,
    revision: Signal<u64>,
    hunks: Signal<Vec<usize>>,
    jump: Signal<Jump>,
    handle: ScrollHandle,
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
            count: cx.signal(0),
            revision: cx.signal(0),
            hunks: cx.signal(Vec::new()),
            jump: cx.signal(None),
            handle: ScrollHandle::new(cx),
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
        let list = lazy_list(
            pane.count,
            pane.revision,
            ROW_HEIGHT,
            move |cx, index| match pane
                .rows
                .with_untracked(cx, |rows| rows.get(index).cloned())
            {
                Some(Row::Full(line)) => full_row(ui.scheme, line).boxed(),
                Some(Row::Pair(old, new)) => {
                    hstack((half(ui.scheme, old, false), half(ui.scheme, new, true)))
                        .items_stretch()
                        .gap(2.0)
                        .boxed()
                }
                None => vstack(()).boxed(),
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
    let hunk = pane.hunks.with(rt, |hunks| {
        (!hunks.is_empty()).then(|| {
            let at = current(hunks, jump, offset);
            format!("Hunk {} of {}", at + 1, hunks.len())
        })
    });
    parts.extend(hunk);
    let (added, removed) = pane.totals.get(rt);
    if pane.count.get(rt) != 0 {
        // Counted from the lines shown, which the note says if cut short.
        parts.push(format!("+{added} −{removed}"));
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
        pane.hunks.with(rt, |hunks| {
            target(hunks, jump, offset, forward)
                .and_then(|hunk| hunks.get(hunk).map(|&row| (hunk, row)))
        })
    };
    button(label)
        .bg(tone(scheme, |p| p.raised))
        .disabled(bind(move |rt| find(rt).is_none()))
        .on_click(move |cx, _| {
            if let Some((hunk, row)) = find(cx) {
                pane.handle.scroll_to_index(cx, row);
                let at = pane.handle.offset().with_untracked(cx, |o| o.y);
                pane.jump.set(cx, Some((hunk, at)));
            }
        })
}

fn code(scheme: Signal<Look>, content: Arc<str>) -> impl View {
    text(content.to_string())
        .modifier(code_font())
        .text_size(sized(12.0))
        .text_color(tone(scheme, |p| p.text))
        .truncate()
        .min_w(0.0)
}

fn number(scheme: Signal<Look>, shown: String) -> impl View {
    text(shown)
        .modifier(code_font())
        .text_size(sized(12.0))
        .text_color(tone(scheme, |p| p.muted))
        .shrink(0.0)
}

fn digits(n: Option<u32>) -> String {
    n.map_or_else(String::new, |n| n.to_string())
}

fn full_row(scheme: Signal<Look>, line: Line) -> impl View {
    let kind = line.kind;
    let numbers = format!("{:>5} {:>5}", digits(line.old), digits(line.new));
    hstack((
        number(scheme, numbers),
        code(scheme, line.text),
        text(line.context.to_string())
            .modifier(code_font())
            .text_size(sized(12.0))
            .text_color(tone(scheme, |p| p.muted))
            .truncate()
            .min_w(0.0),
    ))
    .items_center()
    .gap(8.0)
    .px(6.0)
    .overflow_hidden()
    .bg(bind(move |rt| line_color(scheme.get(rt), kind)))
}

/// One side of a pair; blank where the other side has no counterpart.
fn half(scheme: Signal<Look>, line: Option<Line>, new: bool) -> impl View {
    let kind = line.as_ref().map(|l| l.kind);
    let (shown, content) = line.map_or_else(
        || (None, Arc::from("")),
        |l| (if new { l.new } else { l.old }, l.text),
    );
    hstack((
        number(scheme, format!("{:>5}", digits(shown))),
        code(scheme, content),
    ))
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
