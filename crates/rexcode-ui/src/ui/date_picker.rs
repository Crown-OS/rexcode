//! A month grid that picks a day and hands it on as an ISO 8601 date.
//!
//! Chats carry no timestamps, so there is nothing to filter the list by. The
//! composer uses the picker to write a date into the draft instead.
//!
//! The grid takes the keyboard on opening: arrows move by day and week, Page Up
//! and Page Down by month, Home and End to the ends of the week, and Enter or
//! Space picks. Escape closes without picking. It is shown in a dialog, because
//! the toolkit's popover only opens downwards and the composer is at the bottom
//! of the window.

use std::time::{SystemTime, UNIX_EPOCH};

use crownui::ext::{Key, NamedKey};
use crownui::kit::{CalendarDate, dialog};
use crownui::prelude::*;

use super::set;
use super::theme::{Look, tone};

/// Six weeks, so that the grid keeps its height in every month.
const CELLS: usize = 42;
const WEEKDAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];

/// The button that opens the picker, and the picker itself. `pick` is given the
/// chosen day after the picker has closed.
pub(super) fn button_with_picker(
    label: &'static str,
    scheme: Signal<Look>,
    pick: impl Fn(&mut Cx, CalendarDate) + Clone + 'static,
) -> impl View {
    component(move |cx| {
        let open = cx.signal(false);
        hstack((
            button(label)
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, event| {
                    event.stop_propagation();
                    open.set(cx, true);
                }),
            dialog(open, move || picker(scheme, open, pick.clone())),
        ))
    })
}

/// Built on every opening, so it always starts on the current day.
fn picker(
    scheme: Signal<Look>,
    open: Signal<bool>,
    pick: impl Fn(&mut Cx, CalendarDate) + Clone + 'static,
) -> impl View {
    component(move |cx| {
        let today = today();
        // The day the keyboard is on. Its month is the one shown.
        let cursor = cx.signal(today);
        let choose = move |cx: &mut Cx, day: CalendarDate| {
            open.set(cx, false);
            pick(cx, day);
        };
        let key_choose = choose.clone();

        let weekdays = hstack(
            WEEKDAYS
                .iter()
                .map(|name| {
                    text(*name)
                        .text_size(11.0)
                        .text_center()
                        .text_color(tone(scheme, |p| p.muted))
                })
                .collect::<Vec<_>>(),
        )
        .grid()
        .grid_cols(7);
        let days = vstack(
            (0..CELLS)
                .map(|cell| day_button(scheme, cursor, today, cell, choose.clone()))
                .collect::<Vec<_>>(),
        )
        .grid()
        .grid_cols(7)
        .gap(2.0)
        .role(Role::Group)
        .label("Calendar days")
        .focusable(true)
        .on_key_down(move |cx, event| {
            if !event.modifiers.is_empty() {
                return;
            }
            let day = cursor.with_untracked(cx, |day| *day);
            if matches!(
                event.key,
                Key::Named(NamedKey::Enter | NamedKey::Space) | Key::Character(' ')
            ) {
                event.prevent_default();
                event.stop_propagation();
                key_choose(cx, day);
            } else if let Some(next) = moved(day, event.key) {
                event.prevent_default();
                event.stop_propagation();
                set(cx, cursor, next);
            }
        });

        // The grid comes before the month buttons, so that the dialog gives it
        // the keyboard.
        vstack((
            text(bind(move |rt| cursor.get(rt).month_title()))
                .role(Role::Heading)
                .font_semibold(),
            weekdays,
            days,
            text(bind(move |rt| iso(cursor.get(rt))))
                .text_size(12.0)
                .text_color(tone(scheme, |p| p.muted)),
            hstack((
                month_button(scheme, cursor, "Previous month", -1),
                month_button(scheme, cursor, "Next month", 1),
                spacer(),
                button("Cancel")
                    .label("Cancel date")
                    .bg(tone(scheme, |p| p.raised))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        open.set(cx, false);
                    }),
            ))
            .items_center()
            .gap(8.0),
        ))
        .items_stretch()
        .w(360.0)
        .gap(8.0)
        // A press in the card is not a press on what lies behind it.
        .on_click(|_, event| event.stop_propagation())
    })
}

fn day_button(
    scheme: Signal<Look>,
    cursor: Signal<CalendarDate>,
    today: CalendarDate,
    cell: usize,
    choose: impl Fn(&mut Cx, CalendarDate) + 'static,
) -> impl View {
    let day = move |rt: &mut Runtime| grid_day(cursor.get(rt), cell);
    button(bind(move |rt| day(rt).day.to_string()))
        .label(bind(move |rt| iso(day(rt))))
        // One Tab stop for the grid, not one for each day.
        .focusable(false)
        .px(0.0)
        .justify_center()
        .bg(bind(move |rt| {
            let palette = super::theme::palette(scheme.get(rt));
            if day(rt) == cursor.get(rt) {
                palette.accent
            } else {
                palette.surface
            }
        }))
        .text_color(bind(move |rt| {
            let palette = super::theme::palette(scheme.get(rt));
            let (day, cursor) = (day(rt), cursor.get(rt));
            if day == cursor {
                palette.on_accent
            } else if day.month != cursor.month {
                palette.muted
            } else {
                palette.text
            }
        }))
        .border(1.0)
        .border_color(bind(move |rt| {
            let palette = super::theme::palette(scheme.get(rt));
            if day(rt) == today {
                palette.accent
            } else {
                palette.surface
            }
        }))
        .on_click(move |cx, event| {
            event.stop_propagation();
            let day = cursor.with_untracked(cx, |shown| grid_day(*shown, cell));
            choose(cx, day);
        })
}

fn month_button(
    scheme: Signal<Look>,
    cursor: Signal<CalendarDate>,
    label: &'static str,
    months: i32,
) -> impl View {
    button(label)
        .bg(tone(scheme, |p| p.raised))
        .on_click(move |cx, event| {
            event.stop_propagation();
            cursor.update(cx, |day| *day = shifted(*day, months));
        })
}

/// The day in UTC: the standard library does not know the local time zone.
fn today() -> CalendarDate {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    CalendarDate::from_days_since_epoch((seconds / 86_400) as i64)
}

/// `date` as `YYYY-MM-DD`.
fn iso(date: CalendarDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// `draft` with `date` at its end, apart from the words around it.
pub(super) fn appended(draft: &str, date: CalendarDate) -> String {
    let space = if draft.is_empty() || draft.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{draft}{space}{} ", iso(date))
}

fn offset(date: CalendarDate, days: i64) -> CalendarDate {
    CalendarDate::from_days_since_epoch(date.days_since_epoch() + days)
}

/// The same day of another month, or that month's last day if it is shorter.
fn shifted(date: CalendarDate, months: i32) -> CalendarDate {
    let first = date.first_of_month_shifted(months);
    CalendarDate::new(first.year, first.month, date.day)
}

/// The day in `cell` of the Monday-first grid around the month of `shown`.
fn grid_day(shown: CalendarDate, cell: usize) -> CalendarDate {
    let first = shown.first_of_month_shifted(0);
    offset(first, cell as i64 - i64::from(first.weekday_from_monday()))
}

/// Where `key` takes the keyboard from `date`, if it moves it at all.
fn moved(date: CalendarDate, key: Key) -> Option<CalendarDate> {
    let Key::Named(key) = key else {
        return None;
    };
    let weekday = i64::from(date.weekday_from_monday());
    Some(match key {
        NamedKey::ArrowLeft => offset(date, -1),
        NamedKey::ArrowRight => offset(date, 1),
        NamedKey::ArrowUp => offset(date, -7),
        NamedKey::ArrowDown => offset(date, 7),
        NamedKey::Home => offset(date, -weekday),
        NamedKey::End => offset(date, 6 - weekday),
        NamedKey::PageUp => shifted(date, -1),
        NamedKey::PageDown => shifted(date, 1),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u8, day: u8) -> CalendarDate {
        CalendarDate::new(year, month, day)
    }

    #[test]
    fn keys_move_across_months_and_years() {
        let from = day(2026, 12, 31);
        let to = |key| moved(from, Key::Named(key));
        assert_eq!(to(NamedKey::ArrowRight), Some(day(2027, 1, 1)));
        assert_eq!(to(NamedKey::ArrowDown), Some(day(2027, 1, 7)));
        assert_eq!(to(NamedKey::ArrowUp), Some(day(2026, 12, 24)));
        // A Thursday.
        assert_eq!(to(NamedKey::Home), Some(day(2026, 12, 28)));
        assert_eq!(to(NamedKey::End), Some(day(2027, 1, 3)));
        assert_eq!(to(NamedKey::Tab), None);
    }

    #[test]
    fn a_shorter_month_takes_its_last_day() {
        assert_eq!(shifted(day(2026, 1, 31), 1), day(2026, 2, 28));
        assert_eq!(shifted(day(2028, 3, 31), -1), day(2028, 2, 29));
    }

    #[test]
    fn the_grid_starts_on_monday_and_dates_are_padded() {
        // March 2026 begins on a Sunday.
        assert_eq!(grid_day(day(2026, 3, 10), 0), day(2026, 2, 23));
        assert_eq!(grid_day(day(2026, 3, 10), 6), day(2026, 3, 1));
        assert_eq!(iso(day(987, 3, 5)), "0987-03-05");
    }

    #[test]
    fn an_inserted_date_is_kept_apart_from_the_draft() {
        let date = day(2026, 3, 5);
        assert_eq!(appended("", date), "2026-03-05 ");
        assert_eq!(appended("due", date), "due 2026-03-05 ");
        assert_eq!(appended("due\n", date), "due\n2026-03-05 ");
    }
}
