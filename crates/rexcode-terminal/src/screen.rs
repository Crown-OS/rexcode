//! The emulated screen, kept current with alacritty_terminal.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

use crate::protocol::Size;

const SCROLLBACK_LINES: usize = 1000;

/// Collects the emulator's answers to queries such as cursor position reports.
#[derive(Clone, Default)]
struct Replies(Arc<Mutex<Vec<u8>>>);

impl Replies {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(text.as_bytes());
        }
    }
}

struct Grid(Size);

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        usize::from(self.0.rows)
    }

    fn columns(&self) -> usize {
        usize::from(self.0.cols)
    }
}

pub(crate) struct Screen {
    term: Term<Replies>,
    parser: Processor<StdSyncHandler>,
    replies: Replies,
    size: Size,
}

impl Screen {
    pub(crate) fn new(size: Size) -> Self {
        let replies = Replies::default();
        let config = Config {
            scrolling_history: SCROLLBACK_LINES,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Grid(size), replies.clone()),
            parser: Processor::new(),
            replies,
            size,
        }
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    /// Applies output and returns any bytes the terminal wants to send back.
    pub(crate) fn advance(&mut self, data: &[u8]) -> Vec<u8> {
        self.parser.advance(&mut self.term, data);
        self.replies.take()
    }

    pub(crate) fn resize(&mut self, size: Size) {
        self.term.resize(Grid(size));
        self.size = size;
    }

    /// The visible lines and the cursor's row and column.
    pub(crate) fn contents(&mut self) -> (Vec<String>, u16, u16) {
        // A program that never ends a synchronized update must not freeze this.
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.parser.stop_sync(&mut self.term);
        }
        let grid = self.term.grid();
        let lines = (0..i32::from(self.size.rows))
            .map(|row| {
                let mut text = String::new();
                for column in 0..usize::from(self.size.cols) {
                    let cell = &grid[Line(row)][Column(column)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        continue;
                    }
                    // A tab is stored in its first cell; the rest are blanks.
                    text.push(if cell.c == '\t' { ' ' } else { cell.c });
                    text.extend(cell.zerowidth().into_iter().flatten());
                }
                text.truncate(text.trim_end_matches(' ').len());
                text
            })
            .collect();
        let cursor = grid.cursor.point;
        let row = u16::try_from(cursor.line.0).unwrap_or(0);
        let column = u16::try_from(cursor.column.0).unwrap_or(0);
        (lines, row, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_cursor_movement_and_wide_characters() {
        let mut screen = Screen::new(Size { rows: 3, cols: 10 });
        screen.advance("abc\r\n世界\x1b[1;1HX".as_bytes());
        let (lines, row, column) = screen.contents();
        assert_eq!(lines, ["Xbc", "世界", ""]);
        assert_eq!((row, column), (0, 1));
    }

    #[test]
    fn answers_a_cursor_position_query() {
        let mut screen = Screen::new(Size::default());
        assert_eq!(screen.advance(b"ab\x1b[6n"), b"\x1b[1;3R");
    }

    #[test]
    fn resizes() {
        let mut screen = Screen::new(Size::default());
        screen.resize(Size { rows: 5, cols: 20 });
        assert_eq!(screen.contents().0.len(), 5);
    }
}
