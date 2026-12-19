//! The screen model: cells, attributes, the scroll region and reflow.
//!
//! A [`Grid`] owns a main buffer (with scrollback) and, while an application
//! asks for it, an alternate buffer without scrollback. All state lives here so
//! the emulator only has to route parsed actions into method calls, and tests
//! can drive the grid directly without a pty.

use std::collections::VecDeque;

use crate::parser::Csi;

/// A colour, in the form the terminal received it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    /// RGB for a palette index, following the xterm defaults.
    pub fn palette(index: u8) -> (u8, u8, u8) {
        const BASE: [(u8, u8, u8); 16] = [
            (0x1e, 0x1e, 0x1e),
            (0xcd, 0x31, 0x31),
            (0x0d, 0xbc, 0x79),
            (0xe5, 0xe5, 0x10),
            (0x24, 0x72, 0xc8),
            (0xbc, 0x3f, 0xbc),
            (0x11, 0xa8, 0xcd),
            (0xe5, 0xe5, 0xe5),
            (0x66, 0x66, 0x66),
            (0xf1, 0x4c, 0x4c),
            (0x23, 0xd1, 0x8b),
            (0xf5, 0xf5, 0x43),
            (0x3b, 0x8e, 0xea),
            (0xd6, 0x70, 0xd6),
            (0x29, 0xb8, 0xdb),
            (0xff, 0xff, 0xff),
        ];
        if index < 16 {
            BASE[index as usize]
        } else if index < 232 {
            let i = index - 16;
            let steps = [0u8, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
            (
                steps[(i / 36) as usize],
                steps[((i % 36) / 6) as usize],
                steps[(i % 6) as usize],
            )
        } else {
            let level = 8 + (index - 232) * 10;
            (level, level, level)
        }
    }
}

/// Bold, italic and friends. Reverse is resolved at paint time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attrs {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub reverse: bool,
    pub hidden: bool,
    pub strike: bool,
}

/// The current drawing attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pen {
    pub fg: Color,
    pub bg: Color,
    pub attrs: Attrs,
}

/// Which half of a wide character a cell holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Width {
    /// An ordinary single-width character.
    #[default]
    One,
    /// The left half of a double-width character.
    Two,
    /// The right half, drawn by its neighbour.
    Tail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub pen: Pen,
    pub width: Width,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            ch: ' ',
            pen: Pen::default(),
            width: Width::One,
        }
    }
}

impl Cell {
    pub fn is_blank(&self) -> bool {
        self.ch == ' ' && self.pen == Pen::default() && self.width == Width::One
    }
}

/// One screen line. `wrapped` marks a line that continues on the next one,
/// which is what reflow uses to re-join logical lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}

impl Row {
    pub fn blank(cols: usize) -> Row {
        Row {
            cells: vec![Cell::default(); cols],
            wrapped: false,
        }
    }

    /// Index one past the last cell that would paint something.
    pub fn used_len(&self) -> usize {
        let mut len = 0;
        for (index, cell) in self.cells.iter().enumerate() {
            if !cell.is_blank() {
                len = index + 1;
            }
        }
        len
    }

    /// The visible text, with wide-character tails skipped.
    pub fn text(&self) -> String {
        self.cells
            .iter()
            .filter(|cell| cell.width != Width::Tail)
            .map(|cell| cell.ch)
            .collect()
    }

    fn trim_to(&mut self, cols: usize) {
        self.cells.resize(cols, Cell::default());
    }
}

/// A contiguous run of cells sharing one pen, ready to paint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub pen: Pen,
    /// Column the run starts at, in cells.
    pub col: usize,
}

/// Cursor shape requested with `DECSCUSR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

/// Terminal modes that change how input and output are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    /// `DECAWM`: wrap at the right margin.
    pub autowrap: bool,
    /// `DECOM`: row addressing is relative to the scroll region.
    pub origin: bool,
    /// `IRM`: printing shifts the rest of the line right.
    pub insert: bool,
    /// `DECCKM`: arrow keys send `SS3` instead of `CSI`.
    pub cursor_keys: bool,
    /// `DECSCNM`: the whole screen is drawn reversed.
    pub reverse_screen: bool,
    /// `DECTCEM`: the cursor is drawn.
    pub cursor_visible: bool,
    /// `2004`: the shell accepts `ESC[200~ ... ESC[201~` paste markers.
    pub bracketed_paste: bool,
    /// Any of `1000`, `1002`, `1003`: the application wants mouse reports.
    pub mouse_reporting: bool,
    /// `1006`: reports use the `SGR` form.
    pub mouse_sgr: bool,
    /// `DECCOLM`: 132-column mode was requested.
    pub wide: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Modes {
            autowrap: true,
            origin: false,
            insert: false,
            cursor_keys: false,
            reverse_screen: false,
            cursor_visible: true,
            bracketed_paste: false,
            mouse_reporting: false,
            mouse_sgr: false,
            wide: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone)]
struct SavedCursor {
    cursor: Cursor,
    pen: Pen,
    origin: bool,
    charset: Charset,
}

/// Which character set the high half of ASCII maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Charset {
    #[default]
    Ascii,
    /// `ESC ( 0`: box drawing characters, as used by `dialog`, `htop` and tmux.
    DecSpecialGraphics,
}

impl Charset {
    /// Map a printed character through this charset.
    pub fn translate(self, ch: char) -> char {
        if self != Charset::DecSpecialGraphics {
            return ch;
        }
        match ch {
            '`' => '◆',
            'a' => '▒',
            'b' => '␉',
            'c' => '␌',
            'd' => '␍',
            'e' => '␊',
            'f' => '°',
            'g' => '±',
            'h' => '␤',
            'i' => '␋',
            'j' => '┘',
            'k' => '┐',
            'l' => '┌',
            'm' => '└',
            'n' => '┼',
            'o' => '⎺',
            'p' => '⎻',
            'q' => '─',
            'r' => '⎼',
            's' => '⎽',
            't' => '├',
            'u' => '┤',
            'v' => '┴',
            'w' => '┬',
            'x' => '│',
            'y' => '≤',
            'z' => '≥',
            '{' => 'π',
            '|' => '≠',
            '}' => '£',
            '~' => '·',
            _ => ch,
        }
    }
}

/// One scrollback-plus-screen buffer.
#[derive(Debug, Clone)]
struct Buffer {
    lines: Vec<Row>,
    scrollback: VecDeque<Row>,
    cursor: Cursor,
    saved: Option<SavedCursor>,
    scroll_top: usize,
    scroll_bottom: usize,
}

impl Buffer {
    fn new(cols: usize, rows: usize) -> Self {
        Buffer {
            lines: vec![Row::blank(cols); rows],
            scrollback: VecDeque::new(),
            cursor: Cursor::default(),
            saved: None,
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
        }
    }
}

/// The whole screen.
#[derive(Debug, Clone)]
pub struct Grid {
    cols: usize,
    rows: usize,
    pen: Pen,
    main: Buffer,
    alt: Option<Buffer>,
    modes: Modes,
    cursor_style: CursorStyle,
    tabs: Vec<bool>,
    charset: Charset,
    pending_wrap: bool,
    last_print: Option<char>,
    scrollback_limit: usize,
    pub title: String,
    pub bell_count: u64,
    /// Set by anything that changes what the screen looks like.
    pub dirty: bool,
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut grid = Grid {
            cols,
            rows,
            pen: Pen::default(),
            main: Buffer::new(cols, rows),
            alt: None,
            modes: Modes::default(),
            cursor_style: CursorStyle::Block,
            tabs: Vec::new(),
            charset: Charset::Ascii,
            pending_wrap: false,
            last_print: None,
            scrollback_limit: 10_000,
            title: String::new(),
            bell_count: 0,
            dirty: true,
        };
        grid.reset_tabs();
        grid
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn modes(&self) -> Modes {
        self.modes
    }

    pub fn pen(&self) -> Pen {
        self.pen
    }

    pub fn cursor(&self) -> Cursor {
        self.active().cursor
    }

    pub fn cursor_style(&self) -> CursorStyle {
        self.cursor_style
    }

    pub fn charset(&self) -> Charset {
        self.charset
    }

    pub fn on_alt_screen(&self) -> bool {
        self.alt.is_some()
    }

    pub fn scrollback_len(&self) -> usize {
        self.main.scrollback.len()
    }

    pub fn set_scrollback_limit(&mut self, limit: usize) {
        self.scrollback_limit = limit;
        self.trim_scrollback();
    }

    fn active(&self) -> &Buffer {
        self.alt.as_ref().unwrap_or(&self.main)
    }

    fn active_mut(&mut self) -> &mut Buffer {
        self.alt.as_mut().unwrap_or(&mut self.main)
    }

    fn touch(&mut self) {
        self.dirty = true;
    }

    /// Rows to paint, oldest first, including `scroll_offset` rows of scrollback.
    pub fn snapshot(&self, scroll_offset: usize) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::with_capacity(self.rows);
        let buffer = self.active();
        let offset = scroll_offset.min(buffer.scrollback.len());
        if offset > 0 {
            let start = buffer.scrollback.len() - offset;
            for row in buffer.scrollback.iter().skip(start).take(offset) {
                rows.push(row.clone());
            }
        }
        for row in &buffer.lines {
            if rows.len() == self.rows {
                break;
            }
            rows.push(row.clone());
        }
        while rows.len() < self.rows {
            rows.push(Row::blank(self.cols));
        }
        rows
    }

    /// Group a row into runs of equal pen, skipping wide-character tails.
    pub fn runs(row: &Row) -> Vec<Run> {
        let mut runs: Vec<Run> = Vec::new();
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.width == Width::Tail {
                continue;
            }
            match runs.last_mut() {
                Some(run) if run.pen == cell.pen => run.text.push(cell.ch),
                _ => runs.push(Run {
                    text: cell.ch.to_string(),
                    pen: cell.pen,
                    col,
                }),
            }
        }
        runs
    }

    // ----- printing -------------------------------------------------------

    /// Print one character at the cursor, honouring autowrap and insert mode.
    pub fn print(&mut self, ch: char) {
        let cols = self.cols;
        let autowrap = self.modes.autowrap;
        let insert = self.modes.insert;
        if self.pending_wrap {
            // The row we are leaving continues on the next one: reflow needs to
            // know that to join them again when the width grows.
            self.pending_wrap = false;
            let row = self.active().cursor.row;
            if let Some(line) = self.active_mut().lines.get_mut(row) {
                line.wrapped = true;
            }
            self.carriage_return();
            self.linefeed();
        }
        let ch = self.charset.translate(ch);
        let width = char_width(ch);
        if width == 2 && cols < 2 {
            return;
        }
        if width == 2 && self.active().cursor.col + 2 > cols {
            if autowrap {
                self.carriage_return();
                self.linefeed();
            } else {
                self.active_mut().cursor.col = cols - 2;
            }
        }
        if insert {
            self.insert_chars(width);
        }
        let row = self.active().cursor.row;
        let col = self.active().cursor.col;
        let pen = self.pen;
        let buffer = self.active_mut();
        if let Some(line) = buffer.lines.get_mut(row) {
            clear_wide_neighbours(line, col, cols);
            if col < line.cells.len() {
                line.cells[col] = Cell {
                    ch,
                    pen,
                    width: if width == 2 { Width::Two } else { Width::One },
                };
            }
            if width == 2 && col + 1 < line.cells.len() {
                line.cells[col + 1] = Cell {
                    ch: ' ',
                    pen,
                    width: Width::Tail,
                };
            }
        }
        let cursor = &mut buffer.cursor;
        cursor.col += width;
        if cursor.col >= cols {
            cursor.col = cols - 1;
            if autowrap {
                self.pending_wrap = true;
            }
        }
        self.last_print = Some(ch);
        self.touch();
    }

    /// `REP`: repeat the last printed character `count` times.
    pub fn repeat(&mut self, count: usize) {
        if let Some(ch) = self.last_print {
            for _ in 0..count {
                self.print(ch);
            }
        }
    }

    // ----- cursor and scrolling -------------------------------------------

    pub fn carriage_return(&mut self) {
        self.active_mut().cursor.col = 0;
        self.pending_wrap = false;
        self.touch();
    }

    /// Index: move down one row, scrolling inside the region when at its foot.
    pub fn linefeed(&mut self) {
        self.pending_wrap = false;
        let (row, bottom) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.scroll_bottom)
        };
        if row >= bottom {
            self.scroll_up(1);
        } else if row + 1 < self.rows {
            self.active_mut().cursor.row = row + 1;
        }
        self.touch();
    }

    pub fn reverse_index(&mut self) {
        self.pending_wrap = false;
        let (row, top) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.scroll_top)
        };
        if row <= top {
            self.scroll_down(1);
        } else {
            self.active_mut().cursor.row = row - 1;
        }
        self.touch();
    }

    pub fn backspace(&mut self) {
        self.pending_wrap = false;
        let cursor = &mut self.active_mut().cursor;
        cursor.col = cursor.col.saturating_sub(1);
        self.touch();
    }

    pub fn tab(&mut self) {
        self.pending_wrap = false;
        let cols = self.cols;
        let mut col = self.active().cursor.col + 1;
        while col < cols && !self.tabs.get(col).copied().unwrap_or(false) {
            col += 1;
        }
        self.active_mut().cursor.col = col.min(cols - 1);
        self.touch();
    }

    pub fn back_tab(&mut self) {
        self.pending_wrap = false;
        let mut col = self.active().cursor.col.saturating_sub(1);
        loop {
            if self.tabs.get(col).copied().unwrap_or(false) || col == 0 {
                break;
            }
            col -= 1;
        }
        self.active_mut().cursor.col = col;
        self.touch();
    }

    fn reset_tabs(&mut self) {
        self.tabs = (0..self.cols).map(|col| col % 8 == 0).collect();
    }

    pub fn set_tab_stop(&mut self) {
        let col = self.active().cursor.col;
        if let Some(slot) = self.tabs.get_mut(col) {
            *slot = true;
        }
    }

    pub fn clear_tab_stop(&mut self, all: bool) {
        if all {
            self.tabs.iter_mut().for_each(|slot| *slot = false);
        } else {
            let col = self.active().cursor.col;
            if let Some(slot) = self.tabs.get_mut(col) {
                *slot = false;
            }
        }
    }

    pub fn move_up(&mut self, count: usize) {
        let top = self.active().scroll_top;
        let cursor = &mut self.active_mut().cursor;
        cursor.row = cursor.row.saturating_sub(count).max(top);
        self.pending_wrap = false;
        self.touch();
    }

    pub fn move_down(&mut self, count: usize) {
        let bottom = self.active().scroll_bottom;
        let cursor = &mut self.active_mut().cursor;
        cursor.row = (cursor.row + count).min(bottom);
        self.pending_wrap = false;
        self.touch();
    }

    pub fn move_left(&mut self, count: usize) {
        let cursor = &mut self.active_mut().cursor;
        cursor.col = cursor.col.saturating_sub(count);
        self.pending_wrap = false;
        self.touch();
    }

    pub fn move_right(&mut self, count: usize) {
        let cols = self.cols;
        let cursor = &mut self.active_mut().cursor;
        cursor.col = (cursor.col + count).min(cols - 1);
        self.pending_wrap = false;
        self.touch();
    }

    pub fn next_line(&mut self, count: usize) {
        self.move_down(count);
        self.carriage_return();
    }

    pub fn previous_line(&mut self, count: usize) {
        self.move_up(count);
        self.carriage_return();
    }

    pub fn set_column(&mut self, col: usize) {
        let cols = self.cols;
        self.active_mut().cursor.col = col.min(cols - 1);
        self.pending_wrap = false;
        self.touch();
    }

    /// `CUP`/`HVP`/`VPA`: one-based, relative to the scroll region in origin mode.
    pub fn goto(&mut self, row: usize, col: usize) {
        let cols = self.cols;
        let rows = self.rows;
        let origin = self.modes.origin;
        let (top, bottom) = {
            let buffer = self.active();
            (buffer.scroll_top, buffer.scroll_bottom)
        };
        let row = if origin {
            (top + row.saturating_sub(1)).min(bottom)
        } else {
            row.saturating_sub(1).min(rows - 1)
        };
        let buffer = self.active_mut();
        buffer.cursor.row = row;
        buffer.cursor.col = col.saturating_sub(1).min(cols - 1);
        self.pending_wrap = false;
        self.touch();
    }

    pub fn save_cursor(&mut self) {
        let saved = {
            let buffer = self.active();
            SavedCursor {
                cursor: buffer.cursor,
                pen: self.pen,
                origin: self.modes.origin,
                charset: self.charset,
            }
        };
        self.active_mut().saved = Some(saved);
    }

    pub fn restore_cursor(&mut self) {
        let Some(saved) = self.active().saved.clone() else {
            return;
        };
        let cols = self.cols;
        let rows = self.rows;
        let buffer = self.active_mut();
        buffer.cursor.row = saved.cursor.row.min(rows - 1);
        buffer.cursor.col = saved.cursor.col.min(cols - 1);
        self.pen = saved.pen;
        self.modes.origin = saved.origin;
        self.charset = saved.charset;
        self.pending_wrap = false;
        self.touch();
    }

    /// `DECSTBM`: one-based, inclusive, defaults to the whole screen.
    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        let rows = self.rows;
        let origin = self.modes.origin;
        let top = top.max(1) - 1;
        let bottom = (bottom.max(1) - 1).min(rows - 1);
        if top < bottom {
            let buffer = self.active_mut();
            buffer.scroll_top = top;
            buffer.scroll_bottom = bottom;
            buffer.cursor.row = if origin { top } else { 0 };
            buffer.cursor.col = 0;
            self.pending_wrap = false;
            self.touch();
        }
    }

    /// Scroll the region up, moving lines into scrollback when the region is
    /// the whole screen and this is the main buffer.
    pub fn scroll_up(&mut self, count: usize) {
        let count = count.max(1).min(self.rows);
        let (top, bottom) = {
            let buffer = self.active();
            (buffer.scroll_top, buffer.scroll_bottom)
        };
        let cols = self.cols;
        let collect = self.alt.is_none() && top == 0;
        let buffer = self.active_mut();
        for _ in 0..count {
            if top > bottom || top >= buffer.lines.len() {
                break;
            }
            let line = buffer.lines.remove(top);
            if collect {
                buffer.scrollback.push_back(line);
            }
            let insert_at = bottom.min(buffer.lines.len());
            buffer.lines.insert(insert_at, Row::blank(cols));
        }
        self.trim_scrollback();
        self.touch();
    }

    pub fn scroll_down(&mut self, count: usize) {
        let count = count.max(1).min(self.rows);
        let (top, bottom) = {
            let buffer = self.active();
            (buffer.scroll_top, buffer.scroll_bottom)
        };
        let cols = self.cols;
        let buffer = self.active_mut();
        for _ in 0..count {
            if top > bottom || bottom >= buffer.lines.len() {
                break;
            }
            buffer.lines.remove(bottom);
            buffer.lines.insert(top, Row::blank(cols));
        }
        self.touch();
    }

    fn trim_scrollback(&mut self) {
        while self.main.scrollback.len() > self.scrollback_limit {
            self.main.scrollback.pop_front();
        }
    }

    // ----- erasing and editing -------------------------------------------

    /// A blank row carrying the current background, as xterm erases with it.
    fn blank_row(&self) -> Row {
        let cell = Cell {
            pen: Pen {
                bg: self.pen.bg,
                ..Pen::default()
            },
            ..Cell::default()
        };
        Row {
            cells: vec![cell; self.cols],
            wrapped: false,
        }
    }

    /// `ED`: 0 cursor to end, 1 start to cursor, 2 whole screen, 3 scrollback.
    pub fn erase_in_display(&mut self, mode: u16) {
        let (row, col) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.cursor.col)
        };
        let cols = self.cols;
        let rows = self.rows;
        if mode == 3 {
            self.main.scrollback.clear();
            self.touch();
            return;
        }
        let blank = self.blank_row();
        let buffer = self.active_mut();
        match mode {
            0 => {
                if let Some(line) = buffer.lines.get_mut(row) {
                    for (cell, fill) in line.cells[col..].iter_mut().zip(&blank.cells[col..]) {
                        *cell = *fill;
                    }
                }
                for index in row + 1..rows {
                    if let Some(line) = buffer.lines.get_mut(index) {
                        *line = blank.clone();
                    }
                }
            }
            1 => {
                for index in 0..row {
                    if let Some(line) = buffer.lines.get_mut(index) {
                        *line = blank.clone();
                    }
                }
                if let Some(line) = buffer.lines.get_mut(row) {
                    let end = col.min(cols - 1) + 1;
                    for (cell, fill) in line.cells[..end].iter_mut().zip(&blank.cells[..end]) {
                        *cell = *fill;
                    }
                }
            }
            _ => {
                for index in 0..rows {
                    if let Some(line) = buffer.lines.get_mut(index) {
                        *line = blank.clone();
                    }
                }
            }
        }
        self.pending_wrap = false;
        self.touch();
    }

    /// `EL`: 0 cursor to end, 1 start to cursor, 2 whole line.
    pub fn erase_in_line(&mut self, mode: u16) {
        let (row, col) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.cursor.col)
        };
        let cols = self.cols;
        let blank = self.blank_row();
        let buffer = self.active_mut();
        let Some(line) = buffer.lines.get_mut(row) else {
            return;
        };
        match mode {
            0 => {
                for (cell, fill) in line.cells[col..].iter_mut().zip(&blank.cells[col..]) {
                    *cell = *fill;
                }
            }
            1 => {
                let end = col.min(cols - 1) + 1;
                for (cell, fill) in line.cells[..end].iter_mut().zip(&blank.cells[..end]) {
                    *cell = *fill;
                }
            }
            2 => {
                line.cells.copy_from_slice(&blank.cells);
                line.wrapped = false;
            }
            _ => {}
        }
        self.pending_wrap = false;
        self.touch();
    }

    /// `ECH`: blank `count` cells without moving the cursor.
    pub fn erase_chars(&mut self, count: usize) {
        let (row, col) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.cursor.col)
        };
        let cols = self.cols;
        let blank = self.blank_row();
        let buffer = self.active_mut();
        if let Some(line) = buffer.lines.get_mut(row) {
            let end = (col + count).min(cols);
            for (cell, fill) in line.cells[col..end].iter_mut().zip(&blank.cells[col..end]) {
                *cell = *fill;
            }
        }
        self.touch();
    }

    /// `ICH`: open a gap of `count` cells at the cursor.
    pub fn insert_chars(&mut self, count: usize) {
        let (row, col) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.cursor.col)
        };
        let cols = self.cols;
        let blank = self.blank_row();
        let buffer = self.active_mut();
        let Some(line) = buffer.lines.get_mut(row) else {
            return;
        };
        for index in (col..cols).rev() {
            line.cells[index] = match index.checked_sub(count) {
                Some(source) if source >= col => line.cells[source],
                _ => blank.cells[index],
            };
        }
        self.touch();
    }

    /// `DCH`: pull the rest of the line left, blanking the tail.
    pub fn delete_chars(&mut self, count: usize) {
        let (row, col) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.cursor.col)
        };
        let cols = self.cols;
        let blank = self.blank_row();
        let buffer = self.active_mut();
        let Some(line) = buffer.lines.get_mut(row) else {
            return;
        };
        for index in col..cols {
            let source = index + count;
            line.cells[index] = if source < cols {
                line.cells[source]
            } else {
                blank.cells[index]
            };
        }
        self.touch();
    }

    /// `IL`: push lines at the cursor down inside the region.
    pub fn insert_lines(&mut self, count: usize) {
        let (row, top, bottom) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.scroll_top, buffer.scroll_bottom)
        };
        if row < top || row > bottom {
            return;
        }
        let cols = self.cols;
        let count = count.max(1).min(bottom - row + 1);
        let buffer = self.active_mut();
        for _ in 0..count {
            buffer.lines.remove(bottom);
            buffer.lines.insert(row, Row::blank(cols));
        }
        buffer.cursor.col = 0;
        self.pending_wrap = false;
        self.touch();
    }

    /// `DL`: pull lines at the cursor up inside the region.
    pub fn delete_lines(&mut self, count: usize) {
        let (row, top, bottom) = {
            let buffer = self.active();
            (buffer.cursor.row, buffer.scroll_top, buffer.scroll_bottom)
        };
        if row < top || row > bottom {
            return;
        }
        let cols = self.cols;
        let count = count.max(1).min(bottom - row + 1);
        let buffer = self.active_mut();
        for _ in 0..count {
            buffer.lines.remove(row);
            buffer.lines.insert(bottom, Row::blank(cols));
        }
        buffer.cursor.col = 0;
        self.pending_wrap = false;
        self.touch();
    }

    // ----- attributes -----------------------------------------------------

    /// `SGR`. Handles the 16/256/truecolour forms in both `;` and `:` notation.
    pub fn sgr(&mut self, csi: &Csi) {
        let empty = csi.params.is_empty()
            || (csi.params.len() == 1
                && csi
                    .params
                    .first()
                    .map(|group| group.iter().all(|value| value.is_none()))
                    .unwrap_or(true));
        if empty {
            self.pen = Pen::default();
            return;
        }
        let mut index = 0;
        while index < csi.params.len() {
            let group = &csi.params[index];
            let Some(value) = group.first().copied().flatten() else {
                index += 1;
                continue;
            };
            match value {
                0 => self.pen = Pen::default(),
                1 => self.pen.attrs.bold = true,
                2 => self.pen.attrs.dim = true,
                3 => self.pen.attrs.italic = true,
                4 => self.pen.attrs.underline = true,
                5 | 6 => self.pen.attrs.blink = true,
                7 => self.pen.attrs.reverse = true,
                8 => self.pen.attrs.hidden = true,
                9 => self.pen.attrs.strike = true,
                21 | 22 => {
                    self.pen.attrs.bold = false;
                    self.pen.attrs.dim = false;
                }
                23 => self.pen.attrs.italic = false,
                24 => self.pen.attrs.underline = false,
                25 => self.pen.attrs.blink = false,
                27 => self.pen.attrs.reverse = false,
                28 => self.pen.attrs.hidden = false,
                29 => self.pen.attrs.strike = false,
                30..=37 => self.pen.fg = Color::Indexed((value - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Indexed((value - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Indexed((value - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Indexed((value - 100 + 8) as u8),
                38 | 48 => {
                    let (color, consumed) = parse_extended_color(&csi.params, index);
                    if value == 38 {
                        self.pen.fg = color;
                    } else {
                        self.pen.bg = color;
                    }
                    index += consumed.saturating_sub(1);
                }
                _ => {}
            }
            index += 1;
        }
        self.touch();
    }

    pub fn set_cursor_style(&mut self, style: u16) {
        self.cursor_style = match style {
            3 | 4 => CursorStyle::Underline,
            5 | 6 => CursorStyle::Bar,
            _ => CursorStyle::Block,
        };
        self.touch();
    }

    /// `ESC ( c` / `ESC ) c` and the `SI`/`SO` shifts.
    pub fn set_charset(&mut self, charset: Charset) {
        self.charset = charset;
    }

    // ----- modes ----------------------------------------------------------

    /// Apply `CSI h` / `CSI l`. Alt-screen modes switch buffers here.
    pub fn set_mode(&mut self, private: bool, mode: u16, on: bool) {
        if private {
            match mode {
                1 => self.modes.cursor_keys = on,
                3 => self.modes.wide = on,
                5 => self.modes.reverse_screen = on,
                6 => {
                    self.modes.origin = on;
                    let top = self.active().scroll_top;
                    self.active_mut().cursor = Cursor {
                        row: if on { top } else { 0 },
                        col: 0,
                    };
                }
                7 => self.modes.autowrap = on,
                25 => self.modes.cursor_visible = on,
                47 | 1047 => self.switch_alt(on, false),
                1048 => {
                    if on {
                        self.save_cursor();
                    } else {
                        self.restore_cursor();
                    }
                }
                1049 => self.switch_alt(on, true),
                1000 | 1002 | 1003 => self.modes.mouse_reporting = on,
                1006 => self.modes.mouse_sgr = on,
                2004 => self.modes.bracketed_paste = on,
                _ => {}
            }
        } else if mode == 4 {
            self.modes.insert = on;
        }
        self.touch();
    }

    fn switch_alt(&mut self, on: bool, save_and_clear: bool) {
        if on {
            if self.alt.is_none() {
                if save_and_clear {
                    self.save_cursor();
                }
                self.alt = Some(Buffer::new(self.cols, self.rows));
            }
        } else if self.alt.take().is_some() && save_and_clear {
            self.restore_cursor();
        }
        self.pending_wrap = false;
    }

    // ----- resize and reflow ---------------------------------------------

    /// Resize, re-wrapping the main buffer when the width changes.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        let width_changed = cols != self.cols;
        if width_changed {
            let before = self.tabs.len();
            self.tabs.resize(cols, false);
            for (col, slot) in self.tabs.iter_mut().enumerate().skip(before) {
                *slot = col % 8 == 0;
            }
        }
        if width_changed && self.alt.is_none() {
            self.reflow(cols, rows);
        } else {
            self.resize_plain(cols, rows);
        }
        self.cols = cols;
        self.rows = rows;
        for buffer in [Some(&mut self.main), self.alt.as_mut()]
            .into_iter()
            .flatten()
        {
            for line in &mut buffer.lines {
                line.trim_to(cols);
            }
            for line in buffer.scrollback.iter_mut() {
                line.trim_to(cols);
            }
            buffer.cursor.col = buffer.cursor.col.min(cols - 1);
            buffer.cursor.row = buffer.cursor.row.min(rows - 1);
            buffer.scroll_top = 0;
            buffer.scroll_bottom = rows - 1;
        }
        self.pending_wrap = false;
        self.touch();
    }

    /// Height-only (or alt-screen) resize: keep lines, pad or push to scrollback.
    fn resize_plain(&mut self, cols: usize, rows: usize) {
        let collect = self.alt.is_none();
        let buffer = self.active_mut();
        for line in &mut buffer.lines {
            line.trim_to(cols);
        }
        while buffer.lines.len() > rows {
            let line = buffer.lines.remove(0);
            if collect {
                buffer.scrollback.push_back(line);
            }
        }
        while buffer.lines.len() < rows {
            buffer.lines.push(Row::blank(cols));
        }
        self.trim_scrollback();
    }

    /// Re-wrap the main buffer for a new width, keeping the cursor in place.
    fn reflow(&mut self, new_cols: usize, new_rows: usize) {
        let old_cols = self.cols;
        let scrollback_len = self.main.scrollback.len();
        let cursor_row = scrollback_len + self.main.cursor.row;
        let cursor_col = self.main.cursor.col;

        let mut rows: Vec<Row> = self.main.scrollback.drain(..).collect();
        rows.append(&mut self.main.lines);

        // 1. Join soft-wrapped rows back into logical lines.
        let mut logical: Vec<Vec<Cell>> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        let mut index = 0;
        while index < rows.len() {
            starts.push(index);
            let mut cells: Vec<Cell> = Vec::new();
            let mut row = index;
            loop {
                let line = &rows[row];
                let take = if line.wrapped {
                    line.cells.len()
                } else {
                    line.used_len()
                };
                cells.extend(line.cells.iter().take(take).copied());
                if line.wrapped && row + 1 < rows.len() {
                    row += 1;
                } else {
                    break;
                }
            }
            logical.push(cells);
            index = row + 1;
        }

        // 2. Where the cursor sits, in cells from the top of the buffer.
        let mut cursor_line = 0;
        for (line, start) in starts.iter().enumerate() {
            if *start <= cursor_row {
                cursor_line = line;
            }
        }
        let cells_before: usize = logical.iter().take(cursor_line).map(Vec::len).sum();
        let rows_into_line =
            cursor_row.saturating_sub(starts.get(cursor_line).copied().unwrap_or(0));
        let cursor_offset = cells_before + rows_into_line * old_cols + cursor_col;

        // 3. Re-split every logical line at the new width.
        let mut rebuilt: Vec<Row> = Vec::with_capacity(rows.len() + 1);
        for cells in &logical {
            if cells.is_empty() {
                rebuilt.push(Row::blank(new_cols));
                continue;
            }
            let mut start = 0;
            while start < cells.len() {
                let mut chunk: Vec<Cell> = Vec::with_capacity(new_cols);
                let mut cursor = start;
                while cursor < cells.len() && chunk.len() < new_cols {
                    let cell = cells[cursor];
                    if cell.width == Width::Two && chunk.len() + 2 > new_cols {
                        // A wide character cannot straddle the margin.
                        chunk.push(Cell::default());
                        break;
                    }
                    chunk.push(cell);
                    cursor += 1;
                    if cell.width == Width::Two {
                        if let Some(tail) = cells.get(cursor) {
                            if tail.width == Width::Tail {
                                cursor += 1;
                            }
                        }
                        if chunk.len() < new_cols {
                            chunk.push(Cell {
                                ch: ' ',
                                pen: cell.pen,
                                width: Width::Tail,
                            });
                        }
                    }
                }
                chunk.resize(new_cols, Cell::default());
                rebuilt.push(Row {
                    cells: chunk,
                    wrapped: cursor < cells.len(),
                });
                start = cursor;
            }
        }

        // 4. Locate the cursor in the rebuilt buffer.
        let mut remaining = cursor_offset;
        let mut cursor_row = 0usize;
        let mut cursor_col = 0usize;
        for (index, line) in rebuilt.iter().enumerate() {
            if remaining < line.cells.len() {
                cursor_row = index;
                cursor_col = remaining;
                break;
            }
            remaining -= line.cells.len();
            cursor_row = index;
            cursor_col = 0;
        }

        // 5. Blank rows below the cursor are just padding; dropping them keeps
        //    the screen anchored where the user was looking.
        while rebuilt.len() > cursor_row + 1
            && rebuilt
                .last()
                .map(|row| row.used_len() == 0)
                .unwrap_or(false)
        {
            rebuilt.pop();
        }

        // 6. Split into scrollback and screen, keeping the cursor's row and
        //    column stable even when the scrollback cap drops lines.
        let split = rebuilt.len().saturating_sub(new_rows);
        let mut scrollback: VecDeque<Row> = rebuilt.drain(..split).collect();
        cursor_row = cursor_row.saturating_sub(split);
        while scrollback.len() > self.scrollback_limit {
            if scrollback.pop_front().is_some() {
                cursor_row = cursor_row.saturating_sub(1);
            }
        }
        let mut lines = rebuilt;
        while lines.len() < new_rows {
            lines.push(Row::blank(new_cols));
        }
        self.main.scrollback = scrollback;
        self.main.lines = lines;
        self.main.cursor = Cursor {
            row: cursor_row.min(new_rows - 1),
            col: cursor_col.min(new_cols - 1),
        };
        self.main.scroll_top = 0;
        self.main.scroll_bottom = new_rows - 1;
    }
}

/// Cells a character occupies: two for the East Asian wide ranges.
pub fn char_width(ch: char) -> usize {
    let code = ch as u32;
    if code < 0x1100 {
        return 1;
    }
    let wide = (0x1100..=0x115f).contains(&code)
        || (0x2e80..=0x303e).contains(&code)
        || (0x3041..=0x33ff).contains(&code)
        || (0x3400..=0x4dbf).contains(&code)
        || (0x4e00..=0x9fff).contains(&code)
        || (0xa000..=0xa4cf).contains(&code)
        || (0xa960..=0xa97f).contains(&code)
        || (0xac00..=0xd7a3).contains(&code)
        || (0xf900..=0xfaff).contains(&code)
        || (0xfe30..=0xfe4f).contains(&code)
        || (0xfe50..=0xfe6f).contains(&code)
        || (0xff00..=0xff60).contains(&code)
        || (0xffe0..=0xffe6).contains(&code)
        || (0x1f300..=0x1f64f).contains(&code)
        || (0x1f900..=0x1f9ff).contains(&code)
        || (0x20000..=0x2fffd).contains(&code)
        || (0x30000..=0x3fffd).contains(&code);
    if wide {
        2
    } else {
        1
    }
}

/// Clear the other half of any wide character the cursor is about to overwrite.
fn clear_wide_neighbours(line: &mut Row, col: usize, cols: usize) {
    if col < line.cells.len() && line.cells[col].width == Width::Tail && col > 0 {
        line.cells[col - 1] = Cell::default();
    }
    if col < line.cells.len() && line.cells[col].width == Width::Two && col + 1 < cols {
        line.cells[col + 1] = Cell::default();
    }
}

/// Read an `SGR 38`/`48` colour, in `;` or `:` notation. Returns the colour and
/// how many parameter groups it consumed.
fn parse_extended_color(params: &[Vec<Option<u16>>], index: usize) -> (Color, usize) {
    let group = &params[index];
    // Colon form: everything lives in one group: 38:5:n or 38:2:[cs]:r:g:b.
    if group.len() > 1 {
        return match group.get(1).copied().flatten() {
            Some(5) => (
                group
                    .get(2)
                    .copied()
                    .flatten()
                    .map(|n| Color::Indexed(n.min(255) as u8))
                    .unwrap_or(Color::Default),
                1,
            ),
            Some(2) => {
                let offset = if group.len() >= 6 { 3 } else { 2 };
                let red = group.get(offset).copied().flatten().unwrap_or(0);
                let green = group.get(offset + 1).copied().flatten().unwrap_or(0);
                let blue = group.get(offset + 2).copied().flatten().unwrap_or(0);
                (
                    Color::Rgb(
                        red.min(255) as u8,
                        green.min(255) as u8,
                        blue.min(255) as u8,
                    ),
                    1,
                )
            }
            _ => (Color::Default, 1),
        };
    }
    // Semicolon form: 38;5;n or 38;2;r;g;b spread over several groups.
    let mode = params
        .get(index + 1)
        .and_then(|group| group.first().copied().flatten());
    match mode {
        Some(5) => {
            let value = params
                .get(index + 2)
                .and_then(|group| group.first().copied().flatten())
                .unwrap_or(0);
            (Color::Indexed(value.min(255) as u8), 3)
        }
        Some(2) => {
            let component = |offset: usize| {
                params
                    .get(index + offset)
                    .and_then(|group| group.first().copied().flatten())
                    .unwrap_or(0) as u8
            };
            (Color::Rgb(component(2), component(3), component(4)), 5)
        }
        _ => (Color::Default, 2),
    }
}
