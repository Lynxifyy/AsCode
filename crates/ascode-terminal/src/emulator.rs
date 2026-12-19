//! The emulator: routes parsed actions into [`Grid`] operations and collects
//! the bytes the application expects back on the pty (cursor reports, device
//! attributes, and so on).

use crate::grid::{Charset, Grid};
use crate::parser::{Action, Csi, Esc, Parser};

/// A VT100/xterm-compatible screen.
#[derive(Debug)]
pub struct Terminal {
    parser: Parser,
    grid: Grid,
    marker: MarkerFilter,
    responses: Vec<u8>,
    /// Rows scrolled back from the bottom, for the scrollback view.
    scroll_offset: usize,
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        Terminal {
            parser: Parser::new(),
            grid: Grid::new(cols, rows),
            marker: MarkerFilter::default(),
            responses: Vec::new(),
            scroll_offset: 0,
        }
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut Grid {
        &mut self.grid
    }

    pub fn cols(&self) -> usize {
        self.grid.cols()
    }

    pub fn rows(&self) -> usize {
        self.grid.rows()
    }

    /// Feed pty output. Returns nothing; use [`Terminal::take_responses`] for
    /// anything the application asked us to answer.
    pub fn feed(&mut self, bytes: &[u8]) {
        let filtered = self.marker.push(bytes);
        if filtered.is_empty() {
            return;
        }
        let grid = &mut self.grid;
        let responses = &mut self.responses;
        let mut actions: Vec<Action> = Vec::new();
        self.parser
            .feed(&filtered, &mut |action| actions.push(action));
        for action in actions {
            match action {
                Action::Print(ch) => grid.print(ch),
                Action::Execute(byte) => match byte {
                    0x07 => grid.bell_count += 1,
                    0x08 => grid.backspace(),
                    0x09 => grid.tab(),
                    0x0a..=0x0c => grid.linefeed(),
                    0x0d => grid.carriage_return(),
                    0x0e => grid.set_charset(Charset::DecSpecialGraphics),
                    0x0f => grid.set_charset(Charset::Ascii),
                    _ => {}
                },
                Action::Csi(csi) => dispatch_csi(grid, &csi, responses),
                Action::Esc(esc) => dispatch_esc(grid, &esc),
                Action::Osc(payload) => dispatch_osc(grid, &payload),
            }
        }
        // New output means the view belongs at the bottom again.
        self.scroll_offset = 0;
    }

    /// Resize the screen and forget any scrollback view position.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.grid.resize(cols, rows);
        self.scroll_offset = 0;
    }

    /// Bytes the application is waiting for; the caller writes them to the pty.
    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.responses)
    }

    pub fn title(&self) -> &str {
        &self.grid.title
    }

    /// True when the screen changed since the last call.
    pub fn take_dirty(&mut self) -> bool {
        let dirty = self.grid.dirty;
        self.grid.dirty = false;
        dirty
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    /// Scroll the view up by `rows` (towards older output).
    pub fn scroll_view_up(&mut self, rows: usize) {
        let max = self.grid.scrollback_len();
        self.scroll_offset = (self.scroll_offset + rows).min(max);
    }

    /// Scroll the view down by `rows` (towards the live screen).
    pub fn scroll_view_down(&mut self, rows: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(rows);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
    }

    /// Rows to paint, honouring the scrollback view position.
    pub fn snapshot(&self) -> Vec<crate::grid::Row> {
        self.grid.snapshot(self.scroll_offset)
    }

    /// Rows of the live screen only, ignoring the scrollback view.
    pub fn screen(&self) -> Vec<crate::grid::Row> {
        self.grid.snapshot(0)
    }
}

fn dispatch_csi(grid: &mut Grid, csi: &Csi, responses: &mut Vec<u8>) {
    let count = |index: usize, default: u16| -> usize { csi.param(index, default).max(1) as usize };
    match csi.final_byte {
        b'@' => grid.insert_chars(count(0, 1)),
        b'A' => grid.move_up(count(0, 1)),
        b'B' | b'e' => grid.move_down(count(0, 1)),
        b'C' | b'a' => grid.move_right(count(0, 1)),
        b'D' => grid.move_left(count(0, 1)),
        b'E' => grid.next_line(count(0, 1)),
        b'F' => grid.previous_line(count(0, 1)),
        b'G' | b'`' => grid.set_column(csi.param(0, 1) as usize - 1),
        b'H' | b'f' => {
            let row = csi.param(0, 1) as usize;
            let col = csi.param(1, 1) as usize;
            grid.goto(row, col);
        }
        b'I' => {
            for _ in 0..count(0, 1) {
                grid.tab();
            }
        }
        b'J' => grid.erase_in_display(csi.param(0, 0)),
        b'K' => grid.erase_in_line(csi.param(0, 0)),
        b'L' => grid.insert_lines(count(0, 1)),
        b'M' => grid.delete_lines(count(0, 1)),
        b'P' => grid.delete_chars(count(0, 1)),
        b'S' => grid.scroll_up(count(0, 1)),
        b'T' => grid.scroll_down(count(0, 1)),
        b'X' => grid.erase_chars(count(0, 1)),
        b'Z' => {
            for _ in 0..count(0, 1) {
                grid.back_tab();
            }
        }
        b'b' => grid.repeat(count(0, 1)),
        b'd' => {
            let col = grid.cursor().col + 1;
            grid.goto(csi.param(0, 1) as usize, col);
        }
        b'g' => grid.clear_tab_stop(csi.param(0, 0) == 3),
        b'h' => {
            let private = csi.is_private(b'?');
            for index in 0..csi.params.len().max(1) {
                if let Some(mode) = csi.param_opt(index) {
                    grid.set_mode(private, mode, true);
                }
            }
        }
        b'l' => {
            let private = csi.is_private(b'?');
            for index in 0..csi.params.len().max(1) {
                if let Some(mode) = csi.param_opt(index) {
                    grid.set_mode(private, mode, false);
                }
            }
        }
        b'm' => grid.sgr(csi),
        b'n' => match csi.param(0, 0) {
            5 if csi.is_private(b'?') => responses.extend_from_slice(b"\x1b[?0n"),
            5 => responses.extend_from_slice(b"\x1b[0n"),
            6 => {
                let cursor = grid.cursor();
                let report = format!("\x1b[{};{}R", cursor.row + 1, cursor.col + 1);
                if csi.is_private(b'?') {
                    responses.push(0x1b);
                    responses.extend_from_slice(b"[?");
                    responses.extend_from_slice(&report.as_bytes()[2..]);
                } else {
                    responses.extend_from_slice(report.as_bytes());
                }
            }
            _ => {}
        },
        b'c' => {
            if csi.is_private(b'>') {
                responses.extend_from_slice(b"\x1b[>1;10;0c");
            } else {
                responses.extend_from_slice(b"\x1b[?62;22c");
            }
        }
        b'p' => {
            // `CSI ! p` is a soft reset.
            if csi.intermediates == *b"!" {
                soft_reset(grid);
            }
        }
        b'q' => {
            if csi.intermediates == *b" " {
                grid.set_cursor_style(csi.param(0, 0));
            }
        }
        b'r' => {
            let rows = grid.rows() as u16;
            grid.set_scroll_region(csi.param(0, 1) as usize, csi.param(1, rows) as usize);
        }
        b's' => grid.save_cursor(),
        b'u' => grid.restore_cursor(),
        _ => {}
    }
}

fn dispatch_esc(grid: &mut Grid, esc: &Esc) {
    match (esc.intermediates.as_slice(), esc.final_byte) {
        ([], b'7') => grid.save_cursor(),
        ([], b'8') => grid.restore_cursor(),
        ([], b'D') => grid.linefeed(),
        ([], b'E') => {
            grid.carriage_return();
            grid.linefeed();
        }
        ([], b'H') => grid.set_tab_stop(),
        ([], b'M') => grid.reverse_index(),
        ([], b'c') => hard_reset(grid),
        ([b'#'], b'8') => {
            // DECALN: fill the screen with `E`, used by terminal test suites.
            let cols = grid.cols();
            let rows = grid.rows();
            for row in 0..rows {
                grid.goto(row + 1, 1);
                for _ in 0..cols {
                    grid.print('E');
                }
            }
            grid.goto(1, 1);
        }
        ([b'('], b'0') => grid.set_charset(Charset::DecSpecialGraphics),
        ([b'('], _) => grid.set_charset(Charset::Ascii),
        _ => {}
    }
}

fn dispatch_osc(grid: &mut Grid, payload: &[u8]) {
    let Some(separator) = payload.iter().position(|byte| *byte == b';') else {
        return;
    };
    let command = &payload[..separator];
    let rest = &payload[separator + 1..];
    // 0 and 2 set the window title; everything else (clipboard, colours,
    // shell integration, hyperlinks) is ignored for now.
    if command == b"0" || command == b"2" {
        if let Ok(title) = std::str::from_utf8(rest) {
            grid.title = title.to_string();
        }
    }
}

fn soft_reset(grid: &mut Grid) {
    let (cols, rows) = (grid.cols(), grid.rows());
    let title = std::mem::take(&mut grid.title);
    *grid = Grid::new(cols, rows);
    grid.title = title;
}

fn hard_reset(grid: &mut Grid) {
    let (cols, rows) = (grid.cols(), grid.rows());
    *grid = Grid::new(cols, rows);
}

/// Drops the `###PS1JSON### ... ###PS1END###` blocks a shell-integration prompt
/// may print, and passes every other byte through untouched.
#[derive(Debug, Default)]
pub struct MarkerFilter {
    state: MarkerState,
    seen: Vec<u8>,
    at_line_start: bool,
}

#[derive(Debug, Default, PartialEq)]
enum MarkerState {
    #[default]
    Ground,
    /// Matching the opening marker.
    Opening,
    /// Inside a block, discarding bytes until the closing marker.
    Body,
}

const MARKER_START: &[u8] = b"###PS1JSON###";
const MARKER_END: &[u8] = b"###PS1END###";
const MARKER_LIMIT: usize = 8 * 1024;

impl MarkerFilter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut kept = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.step(byte, &mut kept);
        }
        kept
    }

    fn step(&mut self, byte: u8, kept: &mut Vec<u8>) {
        match self.state {
            MarkerState::Ground => {
                if self.at_line_start && byte == b'#' {
                    self.state = MarkerState::Opening;
                    self.seen.clear();
                    self.seen.push(byte);
                    return;
                }
                self.at_line_start = byte == b'\n';
                kept.push(byte);
            }
            MarkerState::Opening => {
                self.seen.push(byte);
                if MARKER_START.starts_with(&self.seen) {
                    if self.seen == MARKER_START {
                        self.state = MarkerState::Body;
                        self.seen.clear();
                    }
                    return;
                }
                kept.extend_from_slice(&self.seen);
                self.seen.clear();
                self.state = MarkerState::Ground;
                self.at_line_start = false;
            }
            MarkerState::Body => {
                self.seen.push(byte);
                if self.seen.len() > MARKER_LIMIT {
                    self.seen.clear();
                    self.state = MarkerState::Ground;
                    return;
                }
                if self.seen.ends_with(MARKER_END) {
                    self.state = MarkerState::Ground;
                    self.seen.clear();
                    self.at_line_start = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Color;

    fn term(cols: usize, rows: usize) -> Terminal {
        Terminal::new(cols, rows)
    }

    fn line(terminal: &Terminal, row: usize) -> String {
        terminal
            .screen()
            .get(row)
            .map(|row| row.text().trim_end().to_string())
            .unwrap_or_default()
    }

    #[test]
    fn text_and_newlines_land_on_consecutive_rows() {
        let mut terminal = term(20, 5);
        terminal.feed(b"first\r\nsecond\r\n");
        assert_eq!(line(&terminal, 0), "first");
        assert_eq!(line(&terminal, 1), "second");
        assert_eq!(terminal.grid().cursor().row, 2);
        assert_eq!(terminal.grid().cursor().col, 0);
    }

    #[test]
    fn autowrap_moves_to_the_next_row_and_marks_the_line_wrapped() {
        let mut terminal = term(5, 4);
        terminal.feed(b"abcdefg");
        assert_eq!(line(&terminal, 0), "abcde");
        assert_eq!(line(&terminal, 1), "fg");
        assert!(terminal.screen()[0].wrapped);
    }

    #[test]
    fn a_full_screen_scrolls_into_scrollback() {
        let mut terminal = term(10, 2);
        terminal.feed(b"one\r\ntwo\r\nthree\r\n");
        // The trailing newline after "three" scrolls it up one row.
        assert_eq!(line(&terminal, 0), "three");
        assert_eq!(line(&terminal, 1), "");
        assert_eq!(terminal.grid().scrollback_len(), 2);
        let scrolled = terminal.grid().snapshot(2);
        assert_eq!(scrolled[0].text().trim_end(), "one");
        assert_eq!(scrolled[1].text().trim_end(), "two");
    }

    #[test]
    fn cursor_addressing_is_one_based() {
        let mut terminal = term(10, 5);
        terminal.feed(b"\x1b[3;4Hx");
        assert_eq!(line(&terminal, 2), "   x");
        assert_eq!(terminal.grid().cursor().col, 4);
    }

    #[test]
    fn erase_in_line_clears_only_the_requested_side() {
        let mut terminal = term(10, 2);
        terminal.feed(b"abcdef\x1b[1;4H\x1b[K");
        assert_eq!(line(&terminal, 0), "abc");
        terminal.feed(b"\x1b[1;1H\x1b[1K");
        assert_eq!(line(&terminal, 0), " bc");
        terminal.feed(b"\x1b[2K");
        assert_eq!(line(&terminal, 0), "");
    }

    #[test]
    fn sgr_sets_colours_that_survive_into_runs() {
        let mut terminal = term(20, 2);
        terminal.feed(b"\x1b[1;31mred\x1b[0m plain");
        let rows = terminal.screen();
        let runs = Grid::runs(&rows[0]);
        assert_eq!(runs[0].text, "red");
        assert_eq!(runs[0].pen.fg, Color::Indexed(1));
        assert!(runs[0].pen.attrs.bold);
        assert_eq!(runs[1].text.trim_end(), " plain");
        assert_eq!(runs[1].pen.fg, Color::Default);
    }

    #[test]
    fn truecolour_works_in_both_notations() {
        let mut terminal = term(20, 2);
        terminal.feed(b"\x1b[38;2;10;20;30mA\x1b[38:2::40:50:60mB");
        let runs = Grid::runs(&terminal.screen()[0]);
        assert_eq!(runs[0].pen.fg, Color::Rgb(10, 20, 30));
        assert_eq!(runs[1].pen.fg, Color::Rgb(40, 50, 60));
    }

    #[test]
    fn a_scroll_region_keeps_the_status_line_in_place() {
        let mut terminal = term(10, 5);
        terminal.feed(b"\x1b[5;1Hstatus");
        // Region is rows 1-4; scrolling must not touch row 5.
        terminal.feed(b"\x1b[1;4r");
        terminal.feed(b"\x1b[4;1H\n\n");
        assert_eq!(line(&terminal, 4), "status");
    }

    #[test]
    fn insert_and_delete_lines_shift_the_region() {
        let mut terminal = term(10, 4);
        terminal.feed(b"a\r\nb\r\nc\r\nd");
        terminal.feed(b"\x1b[2;1H\x1b[L");
        assert_eq!(line(&terminal, 0), "a");
        assert_eq!(line(&terminal, 1), "");
        assert_eq!(line(&terminal, 2), "b");
        terminal.feed(b"\x1b[2;1H\x1b[M");
        assert_eq!(line(&terminal, 1), "b");
    }

    #[test]
    fn the_alternate_screen_restores_the_main_buffer() {
        let mut terminal = term(10, 3);
        terminal.feed(b"main");
        terminal.feed(b"\x1b[?1049h");
        assert!(terminal.grid().on_alt_screen());
        terminal.feed(b"alt");
        assert_eq!(line(&terminal, 0), "alt");
        terminal.feed(b"\x1b[?1049l");
        assert!(!terminal.grid().on_alt_screen());
        assert_eq!(line(&terminal, 0), "main");
        assert_eq!(terminal.grid().cursor().col, 4);
    }

    #[test]
    fn the_alt_screen_sequences_top_uses_restore_the_main_screen() {
        // `smcup`/`rmcup` from terminfo for xterm-256color, plus the window ops
        // that follow them.
        let mut terminal = term(20, 4);
        terminal.feed(b"main\r\n");
        terminal.feed(b"\x1b[?1049h\x1b[22;0;0t\x1b[H\x1b[2Jfull screen app");
        assert_eq!(line(&terminal, 0), "full screen app");
        terminal.feed(b"\x1b[?1049l\x1b[23;0;0t");
        assert_eq!(line(&terminal, 0), "main");
    }

    #[test]
    fn cursor_position_reports_are_answered() {
        let mut terminal = term(10, 4);
        terminal.feed(b"\x1b[2;3H\x1b[6n");
        assert_eq!(terminal.take_responses(), b"\x1b[2;3R");
        terminal.feed(b"\x1b[c");
        assert_eq!(terminal.take_responses(), b"\x1b[?62;22c");
    }

    #[test]
    fn osc_sets_the_window_title() {
        let mut terminal = term(10, 2);
        terminal.feed(b"\x1b]2;~/src\x07");
        assert_eq!(terminal.title(), "~/src");
    }

    #[test]
    fn dec_special_graphics_draws_box_characters() {
        let mut terminal = term(10, 2);
        terminal.feed(b"\x1b(0lqqk\x1b(B");
        assert_eq!(line(&terminal, 0), "┌──┐");
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let mut terminal = term(6, 2);
        terminal.feed("日本".as_bytes());
        let row = &terminal.screen()[0];
        assert_eq!(row.cells[0].ch, '日');
        assert_eq!(row.cells[1].width, crate::grid::Width::Tail);
        assert_eq!(row.cells[2].ch, '本');
        assert_eq!(terminal.grid().cursor().col, 4);
    }

    #[test]
    fn a_wide_character_at_the_margin_wraps_first() {
        let mut terminal = term(4, 3);
        terminal.feed(b"abc");
        terminal.feed("日".as_bytes());
        assert_eq!(line(&terminal, 0), "abc");
        assert_eq!(line(&terminal, 1), "日");
    }

    #[test]
    fn insert_mode_shifts_the_line() {
        let mut terminal = term(10, 2);
        terminal.feed(b"abcd\x1b[1;2H\x1b[4hXY\x1b[4l");
        assert_eq!(line(&terminal, 0), "aXYbcd");
    }

    #[test]
    fn delete_characters_pulls_the_line_left() {
        let mut terminal = term(10, 2);
        terminal.feed(b"abcdef\x1b[1;2H\x1b[2P");
        assert_eq!(line(&terminal, 0), "adef");
    }

    #[test]
    fn tabs_stop_every_eight_columns() {
        let mut terminal = term(30, 2);
        terminal.feed(b"a\tb");
        assert_eq!(line(&terminal, 0), "a       b");
    }

    #[test]
    fn the_bell_is_counted() {
        let mut terminal = term(10, 2);
        terminal.feed(b"\x07\x07");
        assert_eq!(terminal.grid().bell_count, 2);
    }

    #[test]
    fn bracketed_paste_is_reported_as_a_mode() {
        let mut terminal = term(10, 2);
        assert!(!terminal.grid().modes().bracketed_paste);
        terminal.feed(b"\x1b[?2004h");
        assert!(terminal.grid().modes().bracketed_paste);
        terminal.feed(b"\x1b[?2004l");
        assert!(!terminal.grid().modes().bracketed_paste);
    }

    #[test]
    fn a_vim_like_session_leaves_a_sane_screen() {
        let mut terminal = term(20, 5);
        // Enter the alternate screen, hide the cursor, clear, draw a frame.
        terminal.feed(b"\x1b[?1049h\x1b[?25l\x1b[2J\x1b[H");
        terminal.feed(b"\x1b[1;1H~ file.txt\x1b[5;1H\x1b[7m-- INSERT --\x1b[0m");
        assert_eq!(line(&terminal, 0), "~ file.txt");
        assert_eq!(line(&terminal, 4), "-- INSERT --");
        assert!(!terminal.grid().modes().cursor_visible);
        // Leave: the shell's own screen comes back.
        terminal.feed(b"\x1b[?25h\x1b[?1049l");
        assert!(!terminal.grid().on_alt_screen());
        assert!(terminal.grid().modes().cursor_visible);
    }

    #[test]
    fn a_sequence_split_across_feeds_is_handled() {
        let mut terminal = term(10, 2);
        terminal.feed(b"\x1b[3");
        terminal.feed(b"1mX");
        let runs = Grid::runs(&terminal.screen()[0]);
        assert_eq!(runs[0].pen.fg, Color::Indexed(1));
    }

    #[test]
    fn the_ps1json_marker_block_never_reaches_the_screen() {
        let mut terminal = term(20, 3);
        terminal.feed(b"\r\n###PS1JSON###\r\n{\"pid\":\"\"}\r\n###PS1END###\r\n$ ");
        let screen: String = terminal
            .screen()
            .iter()
            .map(|row| row.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!screen.contains("PS1"), "screen was {screen:?}");
        assert!(screen.contains('$'), "screen was {screen:?}");
    }

    #[test]
    fn a_hash_line_that_is_not_a_marker_is_printed() {
        let mut terminal = term(20, 2);
        terminal.feed(b"# a comment\n");
        assert_eq!(line(&terminal, 0), "# a comment");
    }

    #[test]
    fn scrolling_back_does_not_disturb_the_live_screen() {
        let mut terminal = term(10, 2);
        for index in 0..10 {
            terminal.feed(format!("line{index}\r\n").as_bytes());
        }
        let bottom = line(&terminal, 1);
        terminal.scroll_view_up(3);
        assert_eq!(terminal.scroll_offset(), 3);
        let view = terminal.snapshot();
        assert_ne!(view[1].text().trim_end(), bottom);
        terminal.scroll_to_bottom();
        assert_eq!(line(&terminal, 1), bottom);
    }

    #[test]
    fn resizing_narrower_rewraps_the_text() {
        let mut terminal = term(20, 5);
        terminal.feed(b"the quick brown fox jumps\r\nover the lazy dog");
        terminal.resize(10, 5);
        let rows: Vec<String> = terminal
            .screen()
            .iter()
            .map(|row| row.text().trim_end().to_string())
            .collect();
        assert_eq!(rows[0], "the quick");
        assert_eq!(rows[1], "brown fox");
        assert_eq!(rows[2], "jumps");
    }

    #[test]
    fn resizing_wider_joins_the_wrapped_lines_again() {
        let mut terminal = term(10, 5);
        terminal.feed(b"the quick brown fox jumps");
        terminal.resize(30, 5);
        assert_eq!(line(&terminal, 0), "the quick brown fox jumps");
        assert_eq!(terminal.grid().scrollback_len(), 0);
    }

    #[test]
    fn the_cursor_keeps_its_place_through_a_rewrap() {
        let mut terminal = term(10, 5);
        terminal.feed(b"0123456789abc");
        let before = terminal.grid().cursor();
        assert_eq!((before.row, before.col), (1, 3));
        terminal.resize(20, 5);
        let after = terminal.grid().cursor();
        assert_eq!((after.row, after.col), (0, 13));
        terminal.resize(5, 5);
        let again = terminal.grid().cursor();
        assert_eq!((again.row, again.col), (2, 3));
    }

    #[test]
    fn a_hard_reset_clears_the_screen_but_keeps_the_size() {
        let mut terminal = term(12, 4);
        terminal.feed(b"text\x1b[31m");
        terminal.feed(b"\x1bc");
        assert_eq!(line(&terminal, 0), "");
        assert_eq!(terminal.grid().pen().fg, Color::Default);
        assert_eq!(terminal.grid().cols(), 12);
        assert_eq!(terminal.grid().rows(), 4);
    }
}
