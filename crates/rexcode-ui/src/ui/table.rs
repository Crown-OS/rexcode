//! Markdown tables for assistant replies.
//!
//! Every row is its own flex line. Cells take their basis, minimum and growth
//! from widths computed once per column, so all rows divide the available width
//! identically. Columns shrink (and their text wraps) as far as their minimums;
//! a table still wider than its viewport pans sideways: touchpad, scrollbar,
//! drag, or Shift and a mouse wheel.
//!
//! Cells are untrusted and shown as plain text. All work is bounded.

use crownui::ext::WheelDelta;
use crownui::prelude::*;

use super::markdown::{TextHook, mounted as hook_text};
use super::theme::typography::sized;
use super::theme::{Look, tone};

/// Body rows and the header. Later rows are counted but not shown.
const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 16;
/// The most characters shown in one cell.
const MAX_CELL_CHARS: usize = 1024;
/// Characters of a cell that count towards its column's width.
const MEASURED_CHARS: usize = 64;

/// Estimated advance of one narrow character at the default text size.
const CHARACTER_WIDTH: f32 = 7.5;
/// Padding and borders on both sides of a cell.
const CELL_CHROME: f32 = 16.0;
const NARROWEST: f32 = 56.0;
const WIDEST: f32 = 360.0;
/// Wider columns wrap down to this before the table starts to pan.
const WRAP_WIDTH: f32 = 144.0;
/// Distance for one notch of a mouse wheel.
const WHEEL_STEP: f32 = 48.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Column {
    natural: f32,
    min: f32,
}

/// Characters as narrow-character widths: East Asian wide ones count twice.
pub(super) fn units(character: char) -> usize {
    match u32::from(character) {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFF00..=0xFF60
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

fn columns(rows: &[Vec<String>]) -> Vec<Column> {
    let mut widest = Vec::new();
    for row in rows.iter().take(MAX_ROWS) {
        let count = row.len().min(MAX_COLUMNS);
        if widest.len() < count {
            widest.resize(count, 0);
        }
        for (widest, cell) in widest.iter_mut().zip(row) {
            let width = cell
                .chars()
                .take(MEASURED_CHARS)
                .take_while(|character| *character != '\n')
                .map(units)
                .sum();
            *widest = (*widest).max(width);
        }
    }
    widest
        .into_iter()
        .map(|units: usize| {
            let natural = (units as f32 * CHARACTER_WIDTH + CELL_CHROME).clamp(NARROWEST, WIDEST);
            Column {
                natural,
                min: natural.min(WRAP_WIDTH),
            }
        })
        .collect()
}

/// The text of a cell, cut off with an ellipsis when it is too long.
fn shown(cell: &str) -> String {
    match cell.char_indices().nth(MAX_CELL_CHARS) {
        Some((end, _)) => format!("{}…", &cell[..end]),
        None => cell.to_owned(),
    }
}

/// How far a wheel event pans sideways. Sideways motion is left to the scroll
/// container itself; this only turns Shift and a vertical wheel.
pub(super) fn shift_pan(shift: bool, delta: WheelDelta) -> Option<f32> {
    let (WheelDelta::Pixels(vector) | WheelDelta::Lines(vector)) = delta;
    if !shift || vector.x != 0.0 || vector.y == 0.0 {
        return None;
    }
    Some(match delta {
        WheelDelta::Pixels(_) => vector.y,
        WheelDelta::Lines(_) => vector.y * WHEEL_STEP,
    })
}

/// Moves the table sideways by `distance`; whether it could move.
pub(super) fn pan(cx: &mut Cx, handle: ScrollHandle, distance: f32) -> bool {
    let before = handle.offset().with_untracked(cx, |offset| *offset);
    handle.scroll_to_offset(cx, Vector::new(before.x + distance, before.y));
    handle
        .offset()
        .with_untracked(cx, |offset| offset.x != before.x)
}

fn row_view(
    row: usize,
    count: usize,
    rows: Signal<Vec<Vec<String>>>,
    layout: Signal<Vec<Column>>,
    scheme: Signal<Look>,
    start: usize,
    hook: &TextHook,
) -> impl View + use<> {
    let cell = |column: usize| {
        let content = text(bind(move |rt| {
            rows.with(rt, |rows| {
                rows.get(row)
                    .and_then(|cells| cells.get(column))
                    .map(|cell| shown(cell))
                    .unwrap_or_default()
            })
        }))
        .leading(1.4);
        let content = if row == 0 {
            content.font_semibold()
        } else {
            content
        };
        let size = move |pick: fn(Column) -> f32| {
            bind(move |rt| {
                layout.with(rt, |layout| {
                    layout.get(column).copied().map(pick).unwrap_or_default()
                })
            })
        };
        let hook = hook.clone();
        vstack(hook_text(content, move |cx, node| {
            hook(cx, (start + row, column), node)
        }))
        .items_stretch()
        .w(size(|column| column.natural))
        .min_w(size(|column| column.min))
        // At least one, so that the columns together fill spare width.
        .grow(size(|column| column.natural / NARROWEST))
        .shrink(1.0)
        .p(6.0)
        .border(1.0)
        .border_color(tone(scheme, |p| p.border))
    };
    hstack((0..count).map(cell).collect::<Vec<_>>()).items_stretch()
}

/// A table whose first row is the header.
pub(super) fn table(
    rows: Signal<Vec<Vec<String>>>,
    scheme: Signal<Look>,
    start: usize,
    hook: TextHook,
) -> impl View {
    component(move |cx| {
        let layout = cx.signal(Vec::new());
        // Each row's index and number of cells, which decide its views.
        let lines = cx.signal(Vec::new());
        let hidden = cx.signal(0);
        cx.effect(move |runtime| {
            let (next, count, left) = rows.with(runtime, |rows| {
                (
                    columns(rows),
                    rows.len().min(MAX_ROWS),
                    rows.len().saturating_sub(MAX_ROWS),
                )
            });
            let next_lines: Vec<(usize, usize)> = (0..count).map(|row| (row, next.len())).collect();
            if lines.with_untracked(runtime, |lines| *lines != next_lines) {
                lines.set(runtime, next_lines);
            }
            if layout.with_untracked(runtime, |layout| *layout != next) {
                layout.set(runtime, next);
            }
            if hidden.with_untracked(runtime, |hidden| *hidden != left) {
                hidden.set(runtime, left);
            }
        });

        let grid = for_each(
            lines,
            |line: &(usize, usize)| *line,
            move |cx, line| {
                let (row, count) = line.with_untracked(cx, |line| *line);
                row_view(row, count, rows, layout, scheme, start, &hook)
            },
        )
        .flex_col()
        .items_stretch()
        .min_w(bind(move |rt| {
            layout.with(rt, |layout| {
                layout.iter().map(|column| column.min).sum::<f32>()
            })
        }))
        // Room for the scrollbar below the last row.
        .pb(10.0);

        let handle = ScrollHandle::new(cx);
        let viewport = scroll_view(grid)
            .scroll_handle(handle)
            .flex_col()
            .items_stretch()
            .min_w(0.0)
            .shrink(0.0)
            .label("Table")
            .on_wheel(move |cx, event| {
                if let Some(distance) = shift_pan(event.modifiers.shift_key, event.delta)
                    && pan(cx, handle, distance)
                {
                    event.prevent_default();
                }
            })
            .on_drag(move |cx, event| {
                event.stop_propagation();
                pan(cx, handle, -event.delta.x);
            })
            // Panning a table is not scrolling the transcript around it.
            .on_scroll(|_, event| event.stop_propagation());

        let note = show(
            bind(move |rt| hidden.get(rt) > 0),
            move || {
                text(bind(move |rt| {
                    format!("{} more rows not shown", hidden.get(rt))
                }))
                .text_size(sized(11.0))
                .text_color(tone(scheme, |p| p.muted))
            },
            || vstack(()).display_none(),
        );

        vstack((viewport, note)).items_stretch().min_w(0.0).pt(8.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use view::Ui;

    fn owned(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|&cell| cell.to_owned()).collect())
            .collect()
    }

    fn mounted(rows: Vec<Vec<String>>) -> Ui {
        Ui::new(component(move |cx| {
            let rows = cx.signal(rows);
            let scheme = cx.signal(Look {
                hide_emails: false,
                scheme: ColorScheme::Light,
                accent: None,
                weight: Default::default(),
            });
            table(rows, scheme, 0, std::rc::Rc::new(|_, _, _| {}))
        }))
    }

    #[test]
    fn columns_follow_their_widest_cell_within_limits() {
        let long = "x".repeat(10_000);
        let found = columns(&owned(&[&["a", "twelve chars", &long], &["b"]]));
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].natural, NARROWEST);
        assert_eq!(found[0].min, NARROWEST);
        assert_eq!(found[1].natural, 12.0 * CHARACTER_WIDTH + CELL_CHROME);
        assert_eq!(found[2].natural, WIDEST);
        assert_eq!(found[2].min, WRAP_WIDTH);
        assert!(columns(&[]).is_empty());
    }

    #[test]
    fn wide_characters_take_more_room() {
        let found = columns(&owned(&[&["abcdefgh", "表表表表表表表表"]]));
        assert!(found[1].natural > found[0].natural);
    }

    #[test]
    fn work_is_bounded() {
        let mut rows = vec![vec!["a".to_owned(); 100]; MAX_ROWS];
        rows.push(vec!["y".repeat(100)]);
        let found = columns(&rows);
        assert_eq!(found.len(), MAX_COLUMNS);
        assert_eq!(found[0].natural, NARROWEST);

        let cut = shown(&"é".repeat(MAX_CELL_CHARS + 1));
        assert_eq!(cut.chars().count(), MAX_CELL_CHARS + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(shown("short"), "short");
    }

    #[test]
    fn only_shift_turns_a_vertical_wheel_sideways() {
        let lines = WheelDelta::Lines(Vector::new(0.0, 2.0));
        assert_eq!(shift_pan(true, lines), Some(2.0 * WHEEL_STEP));
        assert_eq!(shift_pan(false, lines), None);
        let pixels = WheelDelta::Pixels(Vector::new(0.0, -5.0));
        assert_eq!(shift_pan(true, pixels), Some(-5.0));
        let sideways = WheelDelta::Pixels(Vector::new(3.0, 1.0));
        assert_eq!(shift_pan(true, sideways), None);
    }

    #[test]
    fn shows_header_and_cells_as_written() {
        let mut ui = mounted(owned(&[&["Name", "Value"], &["<b>", "**two**"]]));
        let tree = ui.semantic_tree().to_string();
        for expected in ["Table", "Name", "Value", "<b>", "**two**"] {
            assert!(tree.contains(expected), "{expected} in {tree}");
        }
        assert!(!tree.contains("not shown"));
    }

    #[test]
    fn says_how_many_rows_are_left_out() {
        let rows = (0..MAX_ROWS + 3).map(|row| vec![format!("row-{row}.")]);
        let mut ui = mounted(rows.collect());
        let tree = ui.semantic_tree().to_string();
        assert!(tree.contains("row-199."));
        assert!(!tree.contains("row-200."));
        assert!(tree.contains("3 more rows not shown"));
    }
}
