use std::borrow::Cow;

use crate::edit::{sorted_edits, AppliedEdit, TextEdit};
use crate::rope::Rope;
use crate::selection::{CursorSet, Selection};
use crate::undo::{Transaction, UndoStack};
use crate::{utf16_col_to_byte, utf16_len, Position, Range, TextError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Eol {
    #[default]
    Lf,
    Crlf,
}

impl Eol {
    pub fn detect(text: &str) -> Eol {
        match text.find('\n') {
            Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => Eol::Crlf,
            _ => Eol::Lf,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::Crlf => "\r\n",
        }
    }
}

/// A mutable text document with versioning, cursors and undo history.
#[derive(Debug)]
pub struct TextBuffer {
    rope: Rope,
    eol: Eol,
    version: u64,
    saved_version: u64,
    cursors: CursorSet,
    undo: UndoStack,
}

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        TextBuffer {
            rope: Rope::new(text),
            eol: Eol::detect(text),
            version: 1,
            saved_version: 1,
            cursors: CursorSet::default(),
            undo: UndoStack::default(),
        }
    }

    pub fn text(&self) -> String {
        self.rope.to_string_lossy()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_dirty(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn mark_saved(&mut self) {
        self.saved_version = self.version;
    }

    pub fn eol(&self) -> Eol {
        self.eol
    }

    pub fn set_eol(&mut self, eol: Eol) {
        if eol == self.eol {
            return;
        }
        let text = self.text();
        let normalized = match eol {
            Eol::Lf => text.replace("\r\n", "\n"),
            Eol::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        };
        self.rope = Rope::new(&normalized);
        self.eol = eol;
        self.bump();
    }

    pub fn line_count(&self) -> u32 {
        self.rope.len_lines() as u32
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Line content without its line terminator.
    pub fn line(&self, line: u32) -> Cow<'_, str> {
        let raw = self.rope.line_with_newline(line as usize);
        Cow::Owned(strip_eol(&raw).to_string())
    }

    pub fn line_len_utf16(&self, line: u32) -> u32 {
        utf16_len(&self.line(line))
    }

    pub fn offset_of_line(&self, line: u32) -> usize {
        self.rope.offset_of_line(line as usize)
    }

    pub fn position_at(&self, byte: usize) -> Position {
        let byte = byte.min(self.len_bytes());
        let line = self.rope.line_of_offset(byte);
        let start = self.rope.offset_of_line(line);
        let character = utf16_len(&self.rope.slice(start, byte));
        Position::new(line as u32, character)
    }

    pub fn offset_at(&self, pos: Position) -> usize {
        let line = pos.line.min(self.line_count().saturating_sub(1));
        let start = self.rope.offset_of_line(line as usize);
        let content = self.line(line);
        start + utf16_col_to_byte(&content, pos.character)
    }

    pub fn cursors(&self) -> &CursorSet {
        &self.cursors
    }

    pub fn set_cursors(&mut self, cursors: CursorSet) {
        self.cursors = cursors;
    }

    pub fn undo_len(&self) -> usize {
        self.undo.undo_len()
    }

    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    fn bump(&mut self) {
        self.version += 1;
    }

    /// Insert text at `pos`, translating `\n` to the document's line ending.
    pub fn insert(&mut self, pos: Position, text: &str) -> AppliedEdit {
        let text = self.prepare_text(text);
        let before = self.cursors.clone();
        let edit = self.apply_single(pos, &text);
        self.record(vec![edit.clone()], before, true);
        edit
    }

    pub fn replace(&mut self, range: Range, text: &str) -> AppliedEdit {
        let text = self.prepare_text(text);
        let range = range.normalized();
        let before = self.cursors.clone();
        let start = self.offset_at(range.start);
        let end = self.offset_at(range.end);
        let removed = self.rope.slice(start, end).into_owned();
        self.rope.remove(start, end);
        self.rope.insert(start, &text);
        self.bump();
        let edit = AppliedEdit {
            start,
            removed,
            inserted: text,
        };
        self.record(vec![edit.clone()], before, false);
        edit
    }

    pub fn delete(&mut self, range: Range) -> AppliedEdit {
        self.replace(range, "")
    }

    /// Raw byte slice of the document.
    pub fn slice(&self, start: usize, end: usize) -> String {
        self.rope.slice(start, end).into_owned()
    }

    /// Replace a byte range, recording an undo step. Used by line operations.
    pub fn replace_bytes(&mut self, start: usize, end: usize, text: &str) -> AppliedEdit {
        let start = start.min(self.len_bytes());
        let end = end.min(self.len_bytes()).max(start);
        let before = self.cursors.clone();
        let removed = self.rope.slice(start, end).into_owned();
        self.rope.remove(start, end);
        self.rope.insert(start, text);
        self.bump();
        let edit = AppliedEdit {
            start,
            removed,
            inserted: text.to_string(),
        };
        self.record(vec![edit.clone()], before, false);
        edit
    }

    pub fn insert_bytes(&mut self, at: usize, text: &str) -> AppliedEdit {
        self.replace_bytes(at, at, text)
    }

    fn prepare_text(&self, text: &str) -> String {
        match self.eol {
            Eol::Lf => text.replace("\r\n", "\n"),
            Eol::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        }
    }

    fn apply_single(&mut self, pos: Position, text: &str) -> AppliedEdit {
        let start = self.offset_at(pos);
        self.rope.insert(start, text);
        self.bump();
        AppliedEdit {
            start,
            removed: String::new(),
            inserted: text.to_string(),
        }
    }

    /// Apply a set of non-overlapping edits expressed against the same snapshot.
    /// Edits are applied bottom-up so earlier ranges stay valid; the returned
    /// vector is in ascending document order.
    pub fn apply_edits(&mut self, edits: Vec<TextEdit>) -> Result<Vec<AppliedEdit>, TextError> {
        let before = self.cursors.clone();
        let mut edits = sorted_edits(edits)?;
        for edit in &mut edits {
            edit.text = self.prepare_text(&edit.text);
        }
        let mut resolved = Vec::with_capacity(edits.len());
        for edit in &edits {
            let start = self.offset_at(edit.range.start);
            let end = self.offset_at(edit.range.end);
            resolved.push((start, end, edit.text.clone()));
        }
        let mut applied = Vec::with_capacity(resolved.len());
        for (start, end, text) in resolved.into_iter().rev() {
            let removed = self.rope.slice(start, end).into_owned();
            self.rope.remove(start, end);
            self.rope.insert(start, &text);
            applied.push(AppliedEdit {
                start,
                removed,
                inserted: text,
            });
        }
        applied.reverse();
        if !applied.iter().all(|e| e.is_empty()) {
            self.bump();
            self.record(applied.clone(), before, false);
        }
        Ok(applied)
    }

    fn record(&mut self, edits: Vec<AppliedEdit>, before: CursorSet, coalesce_typing: bool) {
        let after = self.cursors.clone();
        if coalesce_typing && self.try_coalesce(&edits) {
            if let Some(last) = self.undo.last_mut() {
                last.selection_after = after;
            }
            return;
        }
        self.undo.push(Transaction::new(edits, before, after));
    }

    /// Merge a one-character insert into the previous transaction so typing
    /// produces a single undo step, as editors do.
    fn try_coalesce(&mut self, edits: &[AppliedEdit]) -> bool {
        let [edit] = edits else { return false };
        if edit.inserted.is_empty() || edit.inserted.contains('\n') {
            return false;
        }
        let Some(last) = self.undo.last_mut() else {
            return false;
        };
        let [prev] = last.edits.as_mut_slice() else {
            return false;
        };
        if prev.inserted.is_empty()
            || prev.inserted.contains('\n')
            || prev.start + prev.inserted.len() != edit.start
        {
            return false;
        }
        prev.inserted.push_str(&edit.inserted);
        true
    }

    pub fn undo(&mut self) -> Option<Transaction> {
        let transaction = self.undo.undo()?;
        for edit in transaction.edits.iter().rev() {
            let inverse = edit.inverse();
            self.rope.remove(inverse.start, inverse.removed_end());
            self.rope.insert(inverse.start, &inverse.inserted);
        }
        self.cursors = transaction.selection_before.clone();
        self.bump();
        Some(transaction)
    }

    pub fn redo(&mut self) -> Option<Transaction> {
        let transaction = self.undo.redo()?;
        for edit in &transaction.edits {
            self.rope.remove(edit.start, edit.removed_end());
            self.rope.insert(edit.start, &edit.inserted);
        }
        self.cursors = transaction.selection_after.clone();
        self.bump();
        Some(transaction)
    }

    /// The word (identifier-ish run) containing `pos`.
    pub fn word_range(&self, pos: Position) -> Range {
        let line = self.line(pos.line);
        let col_byte = utf16_col_to_byte(&line, pos.character);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let start = line[..col_byte]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word(*c))
            .last()
            .map(|(i, _)| i)
            .unwrap_or(col_byte);
        let end = line[col_byte..]
            .char_indices()
            .take_while(|(_, c)| is_word(*c))
            .last()
            .map(|(i, c)| col_byte + i + c.len_utf8())
            .unwrap_or(col_byte);
        Range::new(
            Position::new(pos.line, utf16_len(&line[..start])),
            Position::new(pos.line, utf16_len(&line[..end])),
        )
    }

    /// Compute where a byte offset lands after applying `edits` (ascending).
    pub fn map_offset(offset: usize, edits: &[AppliedEdit]) -> usize {
        let mut delta: i64 = 0;
        for edit in edits {
            if offset < edit.start {
                break;
            }
            if offset <= edit.end() {
                return (edit.start as i64 + delta + edit.inserted.len() as i64) as usize;
            }
            delta += edit.inserted.len() as i64 - edit.removed.len() as i64;
        }
        (offset as i64 + delta).max(0) as usize
    }

    pub fn selection_after(&self, selection: Selection, edits: &[AppliedEdit]) -> Selection {
        let anchor = Self::map_offset(self.offset_at(selection.anchor), edits);
        let active = Self::map_offset(self.offset_at(selection.active), edits);
        Selection::new(self.position_at(anchor), self.position_at(active))
    }
}

pub fn strip_eol(line: &str) -> &str {
    line.strip_suffix('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_roundtrip_is_utf16_aware() {
        let buf = TextBuffer::new("a😀b\nsecond");
        // 😀 is 4 bytes / 2 UTF-16 units.
        assert_eq!(buf.position_at(1), Position::new(0, 1));
        assert_eq!(buf.position_at(5), Position::new(0, 3));
        assert_eq!(buf.offset_at(Position::new(0, 3)), 5);
        assert_eq!(buf.offset_at(Position::new(1, 3)), 10);
    }

    #[test]
    fn insert_uses_document_eol() {
        let mut buf = TextBuffer::new("a\r\nb");
        assert_eq!(buf.eol(), Eol::Crlf);
        buf.insert(Position::new(0, 1), "\nx");
        assert_eq!(buf.text(), "a\r\nx\r\nb");
    }

    #[test]
    fn multi_edit_application_is_bottom_up() {
        let mut buf = TextBuffer::new("one two three");
        let edits = vec![
            TextEdit::replace(Range::new(Position::new(0, 0), Position::new(0, 3)), "1"),
            TextEdit::replace(Range::new(Position::new(0, 8), Position::new(0, 13)), "3"),
        ];
        let applied = buf.apply_edits(edits).unwrap();
        assert_eq!(buf.text(), "1 two 3");
        assert_eq!(applied.len(), 2);
        assert!(applied[0].start < applied[1].start);
    }

    #[test]
    fn overlapping_edits_are_rejected() {
        let mut buf = TextBuffer::new("abcdef");
        let edits = vec![
            TextEdit::replace(Range::new(Position::new(0, 0), Position::new(0, 3)), "x"),
            TextEdit::replace(Range::new(Position::new(0, 2), Position::new(0, 4)), "y"),
        ];
        assert!(matches!(
            buf.apply_edits(edits),
            Err(TextError::OverlappingEdits(..))
        ));
    }

    #[test]
    fn undo_redo_restores_text_and_cursors() {
        let mut buf = TextBuffer::new("hello");
        buf.set_cursors(CursorSet::single(Selection::cursor(Position::new(0, 5))));
        buf.insert(Position::new(0, 5), " world");
        assert_eq!(buf.text(), "hello world");
        assert!(buf.is_dirty());
        buf.undo().unwrap();
        assert_eq!(buf.text(), "hello");
        buf.redo().unwrap();
        assert_eq!(buf.text(), "hello world");
    }

    #[test]
    fn undo_of_replace_restores_removed_text() {
        let mut buf = TextBuffer::new("alpha beta");
        buf.replace(
            Range::new(Position::new(0, 0), Position::new(0, 5)),
            "omega",
        );
        assert_eq!(buf.text(), "omega beta");
        buf.undo().unwrap();
        assert_eq!(buf.text(), "alpha beta");
        buf.redo().unwrap();
        assert_eq!(buf.text(), "omega beta");
    }

    #[test]
    fn typing_coalesces_into_one_undo_step() {
        let mut buf = TextBuffer::new("");
        for ch in "abc".chars() {
            let end = buf.position_at(buf.len_bytes());
            buf.set_cursors(CursorSet::single(Selection::cursor(end)));
            buf.insert(end, &ch.to_string());
        }
        assert_eq!(buf.text(), "abc");
        assert_eq!(buf.undo_len(), 1);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "");
    }

    #[test]
    fn word_range_finds_identifier() {
        let buf = TextBuffer::new("let alpha_beta = 1;");
        assert_eq!(
            buf.word_range(Position::new(0, 6)),
            Range::new(Position::new(0, 4), Position::new(0, 14))
        );
    }

    #[test]
    fn eol_conversion_rewrites_text() {
        let mut buf = TextBuffer::new("a\nb\n");
        buf.set_eol(Eol::Crlf);
        assert_eq!(buf.text(), "a\r\nb\r\n");
        assert_eq!(buf.line(0), "a");
    }

    #[test]
    fn map_offset_accounts_for_delta() {
        let edits = vec![AppliedEdit {
            start: 2,
            removed: "bc".into(),
            inserted: "B".into(),
        }];
        assert_eq!(TextBuffer::map_offset(0, &edits), 0);
        assert_eq!(TextBuffer::map_offset(3, &edits), 3);
        assert_eq!(TextBuffer::map_offset(6, &edits), 5);
    }
}
