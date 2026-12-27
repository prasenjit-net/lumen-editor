//! Terminal-emulator state for Lumen.
//!
//! This crate adapts the Alacritty-backed state model used by `egui_term`, but
//! deliberately contains no egui or PTY code. Lumen's service layer owns the
//! native shell, while the workbench renders the snapshots exposed here.

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Line},
    term::{self, Term},
};
use std::sync::{Arc, Mutex};
use vte::ansi::Color;

/// Collects what the emulator wants written back to the shell, such as the
/// answer to a cursor-position query. Windows ConPTY sends that query first and
/// withholds all output until it is answered, so dropping replies leaves the
/// terminal blank.
#[derive(Clone, Default)]
struct ReplyQueue(Arc<Mutex<Vec<String>>>);

impl EventListener for ReplyQueue {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(reply) = event
            && let Ok(mut queue) = self.0.lock()
        {
            queue.push(reply);
        }
    }
}

/// A terminal screen cell ready for a GUI renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub character: char,
    pub foreground: TerminalColor,
    pub background: TerminalColor,
    pub cursor: bool,
}

/// Portable color information from the terminal's ANSI state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalColor {
    Named(u16),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// The visible screen, in row-major order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub rows: usize,
    pub columns: usize,
    pub cells: Vec<Cell>,
}

impl Screen {
    pub fn cell(&self, row: usize, column: usize) -> Option<&Cell> {
        (row < self.rows && column < self.columns).then(|| &self.cells[row * self.columns + column])
    }

    pub fn line(&self, row: usize) -> String {
        if row >= self.rows {
            return String::new();
        }
        let start = row * self.columns;
        self.cells[start..start + self.columns]
            .iter()
            .map(|cell| cell.character)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    pub fn row(&self, row: usize) -> Option<&[Cell]> {
        (row < self.rows).then(|| {
            let start = row * self.columns;
            &self.cells[start..start + self.columns]
        })
    }
}

/// What the running program asked of the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputMode {
    /// Arrow keys, Home and End use their application codes.
    pub application_cursor: bool,
    /// Pasted text is marked, so it is not taken for typing.
    pub bracketed_paste: bool,
}

/// ANSI/VT parser and screen grid.
pub struct Terminal {
    term: Term<ReplyQueue>,
    parser: vte::ansi::Processor,
    size: Size,
    replies: ReplyQueue,
}

impl Terminal {
    pub fn new(rows: usize, columns: usize) -> Self {
        Self::with_config(rows, columns, term::Config::default())
    }

    /// Like `new`, with the scrollback bounded to `history_lines`. Task output
    /// uses a small budget so many retained runs cannot hold unbounded memory.
    pub fn with_history(rows: usize, columns: usize, history_lines: usize) -> Self {
        Self::with_config(
            rows,
            columns,
            term::Config {
                scrolling_history: history_lines,
                ..term::Config::default()
            },
        )
    }

    fn with_config(rows: usize, columns: usize, config: term::Config) -> Self {
        let size = Size::new(rows, columns);
        let replies = ReplyQueue::default();
        Self {
            term: Term::new(config, &size, replies.clone()),
            parser: vte::ansi::Processor::new(),
            size,
            replies,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Bytes the emulator answered with since the last call; write them to the
    /// shell's input.
    pub fn take_replies(&mut self) -> Vec<u8> {
        self.replies
            .0
            .lock()
            .map(|mut queue| queue.drain(..).collect::<String>().into_bytes())
            .unwrap_or_default()
    }

    pub fn input_mode(&self) -> InputMode {
        let mode = self.term.mode();
        InputMode {
            application_cursor: mode.contains(term::TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(term::TermMode::BRACKETED_PASTE),
        }
    }

    pub fn resize(&mut self, rows: usize, columns: usize) {
        let size = Size::new(rows, columns);
        if size == self.size {
            return;
        }
        self.term.resize(size);
        self.size = size;
    }

    pub fn clear(&mut self) {
        // The workbench Clear action is an output reset, not the shell's
        // escape-sequence-only erase command: discard retained scrollback too.
        self.term.grid_mut().reset::<Color>();
    }

    /// The retained text, one line per row, trailing blanks and empty tail trimmed.
    pub fn text(&self) -> String {
        let screen = self.screen();
        let mut lines: Vec<String> = (0..screen.rows).map(|row| screen.line(row)).collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        text
    }

    pub fn screen(&self) -> Screen {
        // Preserve Alacritty's scrollback rather than presenting only the
        // viewport. The egui panel owns scrolling, while the emulator stays at
        // the live bottom of its buffer.
        let columns = self.size.columns;
        let grid = self.term.grid();
        let history = grid.history_size();
        let rows = grid.total_lines();
        let cursor = grid.cursor.point;
        let mut cells = Vec::with_capacity(rows * columns);
        for row in 0..rows {
            for column in 0..columns {
                let cell = &grid[Line(row as i32 - history as i32)][Column(column)];
                cells.push(Cell {
                    character: cell.c,
                    foreground: terminal_color(cell.fg),
                    background: terminal_color(cell.bg),
                    cursor: cursor.line == Line(row as i32 - history as i32)
                        && cursor.column == Column(column),
                });
            }
        }
        Screen {
            rows,
            columns,
            cells,
        }
    }
}

fn terminal_color(color: Color) -> TerminalColor {
    match color {
        Color::Named(named) => TerminalColor::Named(named as u16),
        Color::Indexed(index) => TerminalColor::Indexed(index),
        Color::Spec(rgb) => TerminalColor::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Size {
    screen_lines: usize,
    columns: usize,
}

impl Size {
    fn new(rows: usize, columns: usize) -> Self {
        Self {
            screen_lines: rows.max(1),
            columns: columns.max(1),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_program_can_switch_keyboard_modes_on_and_off() {
        let mut terminal = Terminal::new(4, 20);
        assert_eq!(terminal.input_mode(), crate::InputMode::default());
        terminal.feed(b"\x1b[?1h\x1b[?2004h");
        assert!(terminal.input_mode().application_cursor);
        assert!(terminal.input_mode().bracketed_paste);
        terminal.feed(b"\x1b[?1l\x1b[?2004l");
        assert_eq!(terminal.input_mode(), crate::InputMode::default());
    }

    #[test]
    fn bounded_history_keeps_only_the_newest_lines_and_text_exports_them() {
        let mut terminal = Terminal::with_history(4, 20, 10);
        for n in 0..100 {
            terminal.feed(format!("line {n}\r\n").as_bytes());
        }
        let screen = terminal.screen();
        assert!(screen.rows <= 4 + 10, "history is bounded: {}", screen.rows);
        let text = terminal.text();
        assert!(text.contains("line 99\n"), "{text}");
        assert!(!text.contains("line 0\n"), "old lines were dropped");
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
    }

    #[test]
    fn text_of_an_empty_terminal_is_empty_and_clear_resets_it() {
        let mut terminal = Terminal::with_history(3, 10, 5);
        assert_eq!(terminal.text(), "");
        terminal.feed(b"hello\r\n");
        assert_eq!(terminal.text(), "hello\n");
        terminal.clear();
        assert_eq!(terminal.text(), "");
    }

    use super::{Terminal, TerminalColor};

    #[test]
    fn ansi_sequences_update_the_screen_without_leaking_control_text() {
        let mut terminal = Terminal::new(2, 8);
        terminal.feed(b"one\r\n\x1b[31mtwo\x1b[0m");
        let screen = terminal.screen();
        assert_eq!(screen.line(0), "one");
        assert_eq!(screen.line(1), "two");
    }

    #[test]
    fn cursor_position_queries_are_answered_once() {
        let mut terminal = Terminal::new(4, 20);
        terminal.feed(b"ab\x1b[6n");
        assert_eq!(terminal.take_replies(), b"\x1b[1;3R");
        assert!(terminal.take_replies().is_empty());
        assert_eq!(terminal.screen().line(0), "ab");
    }

    #[test]
    fn clear_screen_and_resize_are_emulated() {
        let mut terminal = Terminal::new(2, 4);
        terminal.feed(b"abcd");
        terminal.clear();
        terminal.feed(b"ok");
        assert_eq!(terminal.screen().line(0), "ok");
        terminal.resize(3, 6);
        let screen = terminal.screen();
        assert_eq!(screen.rows, 3);
        assert_eq!(screen.columns, 6);
    }

    #[test]
    fn ansi_cell_colours_are_retained_for_the_renderer() {
        let mut terminal = Terminal::new(1, 4);
        terminal.feed(b"\x1b[31mR\x1b[0m");
        let screen = terminal.screen();
        let cell = screen.cell(0, 0).expect("first cell");
        assert_eq!(cell.character, 'R');
        assert_eq!(cell.foreground, TerminalColor::Named(1));
    }

    #[test]
    fn screen_includes_scrollback_before_the_visible_rows() {
        let mut terminal = Terminal::new(2, 8);
        terminal.feed(b"one\r\ntwo\r\nthree");
        let screen = terminal.screen();
        assert_eq!(screen.rows, 3);
        assert_eq!(screen.line(0), "one");
        assert_eq!(screen.line(2), "three");
    }
}
