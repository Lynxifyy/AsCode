use crate::{Position, Range, TextError};

/// A single replacement requested against a document snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub text: String,
}

impl TextEdit {
    pub fn insert(at: Position, text: impl Into<String>) -> Self {
        TextEdit {
            range: Range::empty(at),
            text: text.into(),
        }
    }

    pub fn replace(range: Range, text: impl Into<String>) -> Self {
        TextEdit {
            range,
            text: text.into(),
        }
    }

    pub fn delete(range: Range) -> Self {
        TextEdit {
            range,
            text: String::new(),
        }
    }
}

/// An edit that has already been applied, expressed in byte offsets so it can
/// be inverted exactly (this is what undo/redo stores).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEdit {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl AppliedEdit {
    /// End of the inserted text in the post-edit document.
    pub fn end(&self) -> usize {
        self.start + self.inserted.len()
    }

    /// End of the removed text in the pre-edit document.
    pub fn removed_end(&self) -> usize {
        self.start + self.removed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.inserted.is_empty()
    }

    pub fn inverse(&self) -> AppliedEdit {
        AppliedEdit {
            start: self.start,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }
}

/// Validate that `edits` are sorted and non-overlapping in document order.
pub fn validate_sorted(edits: &[TextEdit]) -> Result<(), TextError> {
    for window in edits.windows(2) {
        if window[1].range.start.is_before(window[0].range.end) {
            return Err(TextError::OverlappingEdits(1, 0));
        }
    }
    Ok(())
}

/// Sort edits into document order and reject overlaps.
pub fn sorted_edits(mut edits: Vec<TextEdit>) -> Result<Vec<TextEdit>, TextError> {
    for e in &edits {
        if e.range.end.is_before(e.range.start) {
            return Err(TextError::InvertedRange);
        }
    }
    edits.sort_by_key(|e| (e.range.start.line, e.range.start.character));
    validate_sorted(&edits)?;
    Ok(edits)
}
