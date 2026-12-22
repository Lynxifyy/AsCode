//! Text engine for AsCode: a chunked rope, position/offset conversion,
//! transactional edits, undo/redo and multi-cursor selection sets.
//!
//! Positions follow the VS Code convention: `line` is zero-based and
//! `character` counts **UTF-16 code units**, so emoji and astral-plane
//! characters occupy two columns.

mod brackets;
mod buffer;
mod edit;
pub mod ops;
mod rope;
mod selection;
pub mod smart;
pub mod snippet;
mod undo;

pub use brackets::{matching, BracketPair};
pub use buffer::{ChangeEvent, Eol, TextBuffer};
pub use edit::{AppliedEdit, TextEdit};
pub use rope::Rope;
pub use selection::{CursorSet, Selection};
pub use snippet::{Expansion, Tabstop};
pub use undo::{Transaction, UndoStack};

/// Zero-based line/column position. `character` is measured in UTF-16 code units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub const ZERO: Position = Position {
        line: 0,
        character: 0,
    };

    pub const fn new(line: u32, character: u32) -> Self {
        Position { line, character }
    }

    pub fn is_before(self, other: Position) -> bool {
        (self.line, self.character) < (other.line, other.character)
    }
}

/// Half-open range between two positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    pub const fn new(start: Position, end: Position) -> Self {
        Range { start, end }
    }

    pub const fn empty(at: Position) -> Self {
        Range { start: at, end: at }
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    pub fn normalized(self) -> Range {
        if self.end.is_before(self.start) {
            Range {
                start: self.end,
                end: self.start,
            }
        } else {
            self
        }
    }

    pub fn contains(&self, pos: Position) -> bool {
        !pos.is_before(self.start) && pos.is_before(self.end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("line {0} is out of range (buffer has {1} lines)")]
    LineOutOfRange(u32, u32),
    #[error("overlapping edits: edit {0} starts before edit {1} ends")]
    OverlappingEdits(usize, usize),
    #[error("edit range is inverted")]
    InvertedRange,
}

/// Number of UTF-16 code units in `s`.
pub fn utf16_len(s: &str) -> u32 {
    s.chars().map(|c| c.len_utf16() as u32).sum()
}

/// Byte offset inside `s` for a UTF-16 column, clamped to the end of `s`.
pub fn utf16_col_to_byte(s: &str, col: u32) -> usize {
    let mut units = 0u32;
    for (byte, ch) in s.char_indices() {
        if units >= col {
            return byte;
        }
        units += ch.len_utf16() as u32;
    }
    s.len()
}
