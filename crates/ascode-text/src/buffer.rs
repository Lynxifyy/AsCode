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
    changes: Vec<ChangeEvent>,
}

/// One mutation, described in the versions before and after it so consumers can
/// react without diffing: incremental LSP sync, git gutter, folding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEvent {
    /// Version this event produces.
    pub version: u64,
    /// Span of the previous version that was replaced.
    pub range: Range,
    /// Span the inserted text occupies in this version.
    pub new_range: Range,
    pub removed: String,
    pub inserted: String,
}

/// Keep the change log bounded; consumers drain it every frame.
const MAX_PENDING_CHANGES: usize = 1024;

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        TextBuffer {
            rope: Rope::new(text),
            eol: Eol::detect(text),
            version: 1,
            saved_version: 1,
            cursors: CursorSet::default(),
            undo: UndoStack::default(),
            changes: Vec::new(),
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
        let old_end = self.position_at(self.len_bytes());
        let removed = self.text();
        self.rope = Rope::new(&normalized);
        self.eol = eol;
        self.bump();
        let new_end = self.position_at(self.len_bytes());
        self.record_change(
            Range::new(Position::ZERO, old_end),
            Range::new(Position::ZERO, new_end),
            removed,
            self.text(),
        );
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

    /// Changes since the last `take_changes`, oldest first.
    pub fn changes(&self) -> &[ChangeEvent] {
        &self.changes
    }

    /// Drain the pending changes. Callers that mirror the document elsewhere
    /// (language servers, the gutter) call this once per frame.
    pub fn take_changes(&mut self) -> Vec<ChangeEvent> {
        std::mem::take(&mut self.changes)
    }

    /// Hash of a line without its terminator, for gutter and minimap diffs.
    pub fn line_hash(&self, line: u32) -> u64 {
        self.rope.line_hash(line as usize)
    }

    /// Hash of every line in document order.
    pub fn line_hashes(&self) -> Vec<u64> {
        self.rope.line_hashes()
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

    fn record_change(&mut self, range: Range, new_range: Range, removed: String, inserted: String) {
        if removed.is_empty() && inserted.is_empty() {
            return;
        }
        self.changes.push(ChangeEvent {
            version: self.version,
            range,
            new_range,
            removed,
            inserted,
        });
        if self.changes.len() > MAX_PENDING_CHANGES {
            self.changes.drain(..MAX_PENDING_CHANGES / 2);
        }
    }

    /// Insert text at `pos`, translating `\n` to the document's line ending.
    pub fn insert(&mut self, pos: Position, text: &str) -> AppliedEdit {
        let text = self.prepare_text(text);
        let before = self.cursors.clone();
        let edit = self.apply_single(pos, &text);
        let new_end = self.position_at(edit.start + text.len());
        self.record_change(
            Range::new(pos, pos),
            Range::new(pos, new_end),
            String::new(),
            text.clone(),
        );
        self.record(vec![edit.clone()], before, true);
        edit
    }

    pub fn replace(&mut self, range: Range, text: &str) -> AppliedEdit {
        self.replace_with(range, text, false)
    }

    /// Replace as part of typing: consecutive keystrokes join one undo step.
    pub fn replace_typing(&mut self, range: Range, text: &str) -> AppliedEdit {
        self.replace_with(range, text, true)
    }

    /// Close the current typing group so the next edit starts a new undo step.
    pub fn break_undo_group(&mut self) {
        self.undo.break_group();
    }

    fn replace_with(&mut self, range: Range, text: &str, typing: bool) -> AppliedEdit {
        let text = self.prepare_text(text);
        let range = range.normalized();
        let before = self.cursors.clone();
        let start = self.offset_at(range.start);
        let end = self.offset_at(range.end);
        let removed = self.rope.slice(start, end).into_owned();
        self.rope.remove(start, end);
        self.rope.insert(start, &text);
        self.bump();
        let new_end = self.position_at(start + text.len());
        self.record_change(
            range,
            Range::new(range.start, new_end),
            removed.clone(),
            text.clone(),
        );
        let edit = AppliedEdit {
            start,
            removed,
            inserted: text,
        };
        self.record(vec![edit.clone()], before, typing);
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
        let old_range = Range::new(self.position_at(start), self.position_at(end));
        let removed = self.rope.slice(start, end).into_owned();
        self.rope.remove(start, end);
        self.rope.insert(start, text);
        self.bump();
        let new_range = Range::new(old_range.start, self.position_at(start + text.len()));
        self.record_change(old_range, new_range, removed.clone(), text.to_string());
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
        self.apply_edits_with(edits, false)
    }

    /// Apply one keystroke's edits at every cursor, merged into the previous
    /// step when that step typed forward at the same cursors.
    pub fn type_edits(&mut self, edits: Vec<TextEdit>) -> Result<Vec<AppliedEdit>, TextError> {
        self.apply_edits_with(edits, true)
    }

    fn apply_edits_with(
        &mut self,
        edits: Vec<TextEdit>,
        coalesce_typing: bool,
    ) -> Result<Vec<AppliedEdit>, TextError> {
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
        // One event for the batch: it covers the whole span the edits touch,
        // which is what an incremental sync consumer needs and is exact even
        // though the edits themselves are applied bottom-up.
        let span = resolved
            .first()
            .map(|(start, _, _)| *start)
            .zip(resolved.last().map(|(_, end, _)| *end));
        let span_before = span.map(|(start, end)| {
            (
                start,
                end,
                self.position_at(start),
                self.position_at(end),
                self.slice(start, end),
            )
        });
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
            if let Some((start, end, start_pos, end_pos, removed)) = span_before {
                let delta: i64 = applied
                    .iter()
                    .map(|e| e.inserted.len() as i64 - e.removed.len() as i64)
                    .sum();
                let new_end = (end as i64 + delta).max(0) as usize;
                let inserted = self.slice(start, new_end);
                let new_range = Range::new(start_pos, self.position_at(new_end));
                self.record_change(Range::new(start_pos, end_pos), new_range, removed, inserted);
            }
            self.record(applied.clone(), before, coalesce_typing);
        }
        Ok(applied)
    }

    fn record(&mut self, edits: Vec<AppliedEdit>, before: CursorSet, coalesce_typing: bool) {
        let after = self.cursors.clone();
        if coalesce_typing && self.undo.group_open() && self.try_coalesce(&edits) {
            if let Some(last) = self.undo.last_mut() {
                last.selection_after = after;
            }
            return;
        }
        self.undo.push(Transaction::new(edits, before, after));
        self.undo.set_group_open(coalesce_typing);
    }

    /// Merge a keystroke into the previous transaction so a run of typing or
    /// backspacing produces a single undo step, as editors do.
    fn try_coalesce(&mut self, edits: &[AppliedEdit]) -> bool {
        if edits.len() > 1 {
            return self.try_coalesce_many(edits);
        }
        let [edit] = edits else { return false };
        let Some(last) = self.undo.last_mut() else {
            return false;
        };
        let [prev] = last.edits.as_mut_slice() else {
            return false;
        };
        if edit.inserted.is_empty() {
            if edit.removed.is_empty() || edit.removed.contains('\n') {
                return false;
            }
            if !prev.inserted.is_empty() || prev.removed.is_empty() || prev.removed.contains('\n')
            {
                return false;
            }
            if edit.start + edit.removed.len() == prev.start {
                // Backspace: the next removal sits just before the last one.
                prev.start = edit.start;
                prev.removed.insert_str(0, &edit.removed);
                return true;
            }
            if edit.start == prev.start {
                // Forward delete: the next removal sits just after.
                prev.removed.push_str(&edit.removed);
                return true;
            }
            return false;
        }
        if edit.inserted.contains('\n') {
            return false;
        }
        if prev.inserted.is_empty()
            || prev.inserted.contains('\n')
            || prev.start + prev.inserted.len() != edit.start
        {
            return false;
        }
        prev.inserted.push_str(&edit.inserted);
        true
    }

    /// Merge a keystroke typed at several cursors into the previous one, when
    /// the previous step used the same cursors and every edit only inserted.
    fn try_coalesce_many(&mut self, edits: &[AppliedEdit]) -> bool {
        let Some(last) = self.undo.last_mut() else {
            return false;
        };
        if last.edits.len() != edits.len() {
            return false;
        }
        let plain = |edit: &AppliedEdit| {
            edit.removed.is_empty() && !edit.inserted.is_empty() && !edit.inserted.contains('\n')
        };
        if !edits.iter().all(plain) || !last.edits.iter().all(plain) {
            return false;
        }
        let shifts = batch_shifts(&last.edits);
        if !last
            .edits
            .iter()
            .zip(&shifts)
            .zip(edits)
            .all(|((prev, shift), edit)| (prev.end() as i64 + shift) == edit.start as i64)
        {
            return false;
        }
        for (prev, edit) in last.edits.iter_mut().zip(edits) {
            prev.inserted.push_str(&edit.inserted);
        }
        true
    }

    pub fn undo(&mut self) -> Option<Transaction> {
        let transaction = self.undo.undo()?;
        let shifts = batch_shifts(&transaction.edits);
        // Undo removes what the transaction inserted, so the span is measured
        // against the inserted text in the current document.
        let span = transaction
            .edits
            .first()
            .zip(transaction.edits.last())
            .zip(shifts.last())
            .map(|((first, last), shift)| (first.start, (last.end() as i64 + shift) as usize));
        let before = span.map(|(start, end)| {
            (
                start,
                end,
                self.position_at(start),
                self.position_at(end),
                self.slice(start, end),
            )
        });
        for (edit, shift) in transaction.edits.iter().zip(&shifts).rev() {
            let inverse = edit.inverse();
            let start = (inverse.start as i64 + shift) as usize;
            self.rope.remove(start, start + inverse.removed.len());
            self.rope.insert(start, &inverse.inserted);
        }
        self.cursors = transaction.selection_before.clone();
        self.bump();
        if let Some((start, end, start_pos, end_pos, removed)) = before {
            let delta: i64 = transaction
                .edits
                .iter()
                .map(|e| e.removed.len() as i64 - e.inserted.len() as i64)
                .sum();
            let new_end = (end as i64 + delta).max(0) as usize;
            let inserted = self.slice(start, new_end);
            let new_range = Range::new(start_pos, self.position_at(new_end));
            self.record_change(Range::new(start_pos, end_pos), new_range, removed, inserted);
        }
        Some(transaction)
    }

    pub fn redo(&mut self) -> Option<Transaction> {
        let transaction = self.undo.redo()?;
        let shifts = batch_shifts(&transaction.edits);
        let span = transaction
            .edits
            .first()
            .zip(transaction.edits.last())
            .zip(shifts.last())
            .map(|((first, last), shift)| {
                (first.start, (last.removed_end() as i64 + shift) as usize)
            });
        let before = span.map(|(start, end)| {
            (
                start,
                end,
                self.position_at(start),
                self.position_at(end),
                self.slice(start, end),
            )
        });
        for (edit, shift) in transaction.edits.iter().zip(&shifts) {
            let start = (edit.start as i64 + shift) as usize;
            self.rope.remove(start, start + edit.removed.len());
            self.rope.insert(start, &edit.inserted);
        }
        self.cursors = transaction.selection_after.clone();
        self.bump();
        if let Some((start, end, start_pos, end_pos, removed)) = before {
            let delta: i64 = transaction
                .edits
                .iter()
                .map(|e| e.inserted.len() as i64 - e.removed.len() as i64)
                .sum();
            let new_end = (end as i64 + delta).max(0) as usize;
            let inserted = self.slice(start, new_end);
            let new_range = Range::new(start_pos, self.position_at(new_end));
            self.record_change(Range::new(start_pos, end_pos), new_range, removed, inserted);
        }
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

/// Where each edit of a batch sits once the edits before it have been applied.
/// A transaction's edits carry offsets from the document it started with, so
/// replaying them in either direction needs the running shift of the earlier
/// ones.
fn batch_shifts(edits: &[AppliedEdit]) -> Vec<i64> {
    let mut shifts = Vec::with_capacity(edits.len());
    let mut shift = 0i64;
    for edit in edits {
        shifts.push(shift);
        shift += edit.inserted.len() as i64 - edit.removed.len() as i64;
    }
    shifts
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
    fn typing_through_replace_coalesces_into_one_undo_step() {
        let mut buf = TextBuffer::new("");
        for ch in "fn x".chars() {
            let at = buf.position_at(buf.len_bytes());
            buf.replace_typing(Range::new(at, at), &ch.to_string());
        }
        assert_eq!(buf.text(), "fn x");
        assert_eq!(buf.undo_len(), 1);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "");
        buf.redo().unwrap();
        assert_eq!(buf.text(), "fn x");
    }

    #[test]
    fn typing_at_two_cursors_is_one_undo_step() {
        let mut buf = TextBuffer::new("aa\nbb");
        let type_at = |buf: &mut TextBuffer, cursors: &[(u32, u32)], text: &str| {
            let edits: Vec<TextEdit> = cursors
                .iter()
                .map(|(line, character)| {
                    TextEdit::replace(
                        Range::new(
                            Position::new(*line, *character),
                            Position::new(*line, *character),
                        ),
                        text,
                    )
                })
                .collect();
            buf.type_edits(edits).unwrap();
        };
        type_at(&mut buf, &[(0, 2), (1, 2)], "x");
        assert_eq!(buf.text(), "aax\nbbx");
        type_at(&mut buf, &[(0, 3), (1, 3)], "y");
        assert_eq!(buf.text(), "aaxy\nbbxy");
        assert_eq!(buf.undo_len(), 1);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "aa\nbb");
        buf.redo().unwrap();
        assert_eq!(buf.text(), "aaxy\nbbxy");
    }

    #[test]
    fn a_caret_move_breaks_the_typing_group() {
        let mut buf = TextBuffer::new("");
        let at = buf.position_at(0);
        buf.replace_typing(Range::new(at, at), "a");
        let at = buf.position_at(buf.len_bytes());
        buf.replace_typing(Range::new(at, at), "b");
        buf.break_undo_group();
        let at = buf.position_at(buf.len_bytes());
        buf.replace_typing(Range::new(at, at), "c");
        assert_eq!(buf.undo_len(), 2);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "ab");
    }

    #[test]
    fn backspacing_coalesces_into_one_undo_step() {
        let mut buf = TextBuffer::new("");
        for ch in "abc".chars() {
            let at = buf.position_at(buf.len_bytes());
            buf.replace_typing(Range::new(at, at), &ch.to_string());
        }
        for _ in 0..3 {
            let at = buf.position_at(buf.len_bytes());
            let from = buf.position_at(buf.len_bytes().saturating_sub(1));
            buf.replace_typing(Range::new(from, at), "");
        }
        assert_eq!(buf.text(), "");
        assert_eq!(buf.undo_len(), 2);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "abc");
    }

    #[test]
    fn a_newline_ends_the_typing_group() {
        let mut buf = TextBuffer::new("");
        let at = buf.position_at(0);
        buf.replace_typing(Range::new(at, at), "a");
        let at = buf.position_at(buf.len_bytes());
        buf.replace_typing(Range::new(at, at), "\n");
        let at = buf.position_at(buf.len_bytes());
        buf.replace_typing(Range::new(at, at), "b");
        // `a`, the newline and `b` are three steps: a newline never joins.
        assert_eq!(buf.undo_len(), 3);
        buf.undo().unwrap();
        assert_eq!(buf.text(), "a\n");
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
    fn insert_reports_a_change_that_replays_exactly() {
        let mut buf = TextBuffer::new("hello world");
        buf.insert(Position::new(0, 5), ", there");
        let changes = buf.take_changes();
        assert_eq!(changes.len(), 1);
        let change = &changes[0];
        assert_eq!(change.version, buf.version());
        assert_eq!(
            change.range,
            Range::new(Position::new(0, 5), Position::new(0, 5))
        );
        assert_eq!(change.removed, "");
        assert_eq!(change.inserted, ", there");
        assert_eq!(
            change.new_range,
            Range::new(Position::new(0, 5), Position::new(0, 12))
        );
        assert_eq!(replay("hello world", &changes), buf.text());
    }

    #[test]
    fn replace_reports_both_sides_of_the_change() {
        let mut buf = TextBuffer::new("alpha beta");
        buf.replace(
            Range::new(Position::new(0, 0), Position::new(0, 5)),
            "omega",
        );
        let changes = buf.take_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].removed, "alpha");
        assert_eq!(changes[0].inserted, "omega");
        assert_eq!(
            changes[0].new_range,
            Range::new(Position::new(0, 0), Position::new(0, 5))
        );
        assert_eq!(replay("alpha beta", &changes), buf.text());
    }

    #[test]
    fn multi_line_change_reports_line_aware_ranges() {
        let mut buf = TextBuffer::new("one\ntwo\nthree");
        buf.replace(Range::new(Position::new(0, 1), Position::new(2, 2)), "X\nY");
        let change = &buf.take_changes()[0];
        assert_eq!(change.range.start, Position::new(0, 1));
        assert_eq!(change.range.end, Position::new(2, 2));
        assert_eq!(change.inserted, "X\nY");
        assert_eq!(change.new_range.end, Position::new(1, 1));
        assert_eq!(buf.text(), "oX\nYree");
        assert_eq!(
            replay("one\ntwo\nthree", std::slice::from_ref(change)),
            buf.text()
        );
    }

    #[test]
    fn batched_edits_report_one_replayable_change() {
        let mut buf = TextBuffer::new("one two three");
        let edits = vec![
            TextEdit::replace(Range::new(Position::new(0, 0), Position::new(0, 3)), "1"),
            TextEdit::replace(Range::new(Position::new(0, 8), Position::new(0, 13)), "3"),
        ];
        buf.apply_edits(edits).unwrap();
        let changes = buf.take_changes();
        assert_eq!(changes.len(), 1, "a batch must stay one change");
        assert_eq!(replay("one two three", &changes), "1 two 3");
        assert_eq!(changes[0].removed, "one two three");
        assert_eq!(changes[0].inserted, "1 two 3");
    }

    #[test]
    fn undo_and_redo_report_changes() {
        let mut buf = TextBuffer::new("hello");
        buf.insert(Position::new(0, 5), " world");
        buf.take_changes();
        buf.undo().unwrap();
        let undone = buf.take_changes();
        assert_eq!(undone.len(), 1);
        assert_eq!(undone[0].removed, " world");
        assert_eq!(undone[0].inserted, "");
        assert_eq!(replay("hello world", &undone), buf.text());
        buf.redo().unwrap();
        let redone = buf.take_changes();
        assert_eq!(replay("hello", &redone), buf.text());
        assert_eq!(buf.text(), "hello world");
    }

    #[test]
    fn typing_coalesces_into_one_undo_step_but_reports_every_change() {
        let mut buf = TextBuffer::new("");
        for ch in "abc".chars() {
            let end = buf.position_at(buf.len_bytes());
            buf.set_cursors(CursorSet::single(Selection::cursor(end)));
            buf.insert(end, &ch.to_string());
        }
        let changes = buf.take_changes();
        assert_eq!(changes.len(), 3);
        assert_eq!(replay("", &changes), "abc");
        assert_eq!(buf.undo_len(), 1);
    }

    /// Apply each change to a plain string, as an LSP client would, and return
    /// the result. Positions are UTF-16 columns, so the helper converts.
    fn replay(text: &str, changes: &[super::ChangeEvent]) -> String {
        let mut current = text.to_string();
        for change in changes {
            let start = offset_of(&current, change.range.start);
            let end = offset_of(&current, change.range.end);
            current.replace_range(start..end, &change.inserted);
            // The reported new range must match where the text landed.
            assert_eq!(offset_of(&current, change.new_range.start), start);
            assert_eq!(
                offset_of(&current, change.new_range.end),
                start + change.inserted.len()
            );
        }
        current
    }

    fn offset_of(text: &str, pos: Position) -> usize {
        let mut offset = 0usize;
        for _ in 0..pos.line {
            offset += text[offset..].find('\n').map(|i| i + 1).unwrap_or(0);
        }
        let mut units = 0u32;
        for (i, ch) in text[offset..].char_indices() {
            if units >= pos.character || ch == '\n' {
                return offset + i;
            }
            units += ch.len_utf16() as u32;
        }
        text.len()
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
