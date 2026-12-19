use crate::selection::CursorSet;
use crate::AppliedEdit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transaction {
    pub edits: Vec<AppliedEdit>,
    pub selection_before: CursorSet,
    pub selection_after: CursorSet,
    pub label: Option<String>,
}

impl Transaction {
    pub fn new(edits: Vec<AppliedEdit>, before: CursorSet, after: CursorSet) -> Self {
        Transaction {
            edits,
            selection_before: before,
            selection_after: after,
            label: None,
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
}

#[derive(Debug, Clone)]
pub struct UndoStack {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    limit: usize,
    /// Whether the next typing edit may join the last transaction, so a run of
    /// keystrokes undoes in one step and a caret move starts a new one.
    group_open: bool,
}

impl Default for UndoStack {
    fn default() -> Self {
        UndoStack {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: 512,
            group_open: false,
        }
    }
}

impl UndoStack {
    pub fn with_limit(limit: usize) -> Self {
        UndoStack {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
            group_open: false,
        }
    }

    pub fn push(&mut self, transaction: Transaction) {
        self.group_open = false;
        self.redo.clear();
        self.undo.push(transaction);
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
    }

    /// Close the current typing group, so the next edit starts a new step.
    pub fn break_group(&mut self) {
        self.group_open = false;
    }

    pub fn group_open(&self) -> bool {
        self.group_open
    }

    pub fn set_group_open(&mut self, open: bool) {
        self.group_open = open;
    }

    pub fn undo(&mut self) -> Option<Transaction> {
        self.group_open = false;
        let transaction = self.undo.pop()?;
        self.redo.push(transaction.clone());
        Some(transaction)
    }

    pub fn redo(&mut self) -> Option<Transaction> {
        self.group_open = false;
        let transaction = self.redo.pop()?;
        self.undo.push(transaction.clone());
        Some(transaction)
    }

    pub fn last_mut(&mut self) -> Option<&mut Transaction> {
        self.undo.last_mut()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.group_open = false;
    }
}
