use crate::Position;

/// A cursor with an anchor. `anchor == active` means an empty selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Position,
    pub active: Position,
}

impl Selection {
    pub const fn cursor(at: Position) -> Self {
        Selection {
            anchor: at,
            active: at,
        }
    }

    pub const fn new(anchor: Position, active: Position) -> Self {
        Selection { anchor, active }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.active
    }

    pub fn start(&self) -> Position {
        if self.active.is_before(self.anchor) {
            self.active
        } else {
            self.anchor
        }
    }

    pub fn end(&self) -> Position {
        if self.active.is_before(self.anchor) {
            self.anchor
        } else {
            self.active
        }
    }

    pub fn reversed(&self) -> bool {
        self.active.is_before(self.anchor)
    }

    pub fn overlaps(&self, other: &Selection) -> bool {
        !(self.end().is_before(other.start()) || other.end().is_before(self.start()))
            || self.start() == other.start()
            || self.end() == other.end()
    }
}

/// Multi-cursor selection set. `primary` indexes the cursor that owns the
/// viewport; the invariant is that items are sorted and non-overlapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorSet {
    items: Vec<Selection>,
    primary: usize,
}

impl Default for CursorSet {
    fn default() -> Self {
        CursorSet {
            items: vec![Selection::cursor(Position::ZERO)],
            primary: 0,
        }
    }
}

impl CursorSet {
    pub fn new(selections: Vec<Selection>, primary: usize) -> Self {
        let mut set = CursorSet {
            items: selections,
            primary,
        };
        set.normalize();
        set
    }

    pub fn single(selection: Selection) -> Self {
        CursorSet {
            items: vec![selection],
            primary: 0,
        }
    }

    pub fn items(&self) -> &[Selection] {
        &self.items
    }

    pub fn primary(&self) -> Selection {
        self.items[self.primary]
    }

    pub fn primary_index(&self) -> usize {
        self.primary
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Sort by position, drop duplicates and merge overlapping ranges.
    pub fn normalize(&mut self) {
        if self.items.is_empty() {
            self.items.push(Selection::cursor(Position::ZERO));
        }
        let primary = self
            .items
            .get(self.primary)
            .copied()
            .unwrap_or(self.items[0]);
        self.items
            .sort_by_key(|s| (s.start().line, s.start().character));
        let mut merged: Vec<Selection> = Vec::with_capacity(self.items.len());
        for selection in self.items.drain(..) {
            match merged.last_mut() {
                Some(last) if selection.overlaps(last) => {
                    let anchor = if last.start().is_before(selection.start()) {
                        last.anchor
                    } else {
                        selection.anchor
                    };
                    let active = if last.end().is_before(selection.end()) {
                        selection.active
                    } else {
                        last.active
                    };
                    *last = Selection { anchor, active };
                }
                _ => merged.push(selection),
            }
        }
        self.primary = merged.iter().position(|s| *s == primary).unwrap_or(0);
        self.items = merged;
    }

    /// Replace every cursor with a collapsed cursor at its active end.
    pub fn collapse(&mut self) {
        for selection in &mut self.items {
            selection.anchor = selection.active;
        }
        self.normalize();
    }

    pub fn set_primary(&mut self, index: usize) {
        if index < self.items.len() {
            self.primary = index;
        }
    }

    pub fn add(&mut self, selection: Selection) {
        self.items.push(selection);
        self.primary = self.items.len() - 1;
        self.normalize();
    }

    /// Add a cursor `delta` lines away from each existing cursor, keeping the
    /// same column. `line_of` maps a line index to its clamped column count.
    pub fn add_cursor_above_below(&mut self, delta: i64, line_of: impl Fn(u32) -> u32) {
        let mut additions = Vec::new();
        for selection in &self.items {
            let target = selection.active.line as i64 + delta;
            if target < 0 {
                continue;
            }
            let line = target as u32;
            let character = selection.active.character.min(line_of(line));
            additions.push(Selection::cursor(Position::new(line, character)));
        }
        if additions.is_empty() {
            return;
        }
        let primary_before = self.primary();
        self.items.extend(additions);
        self.normalize();
        self.primary = self
            .items
            .iter()
            .position(|s| *s == primary_before)
            .unwrap_or(0);
    }

    /// Map every position through `f` (used after an edit shifts offsets).
    pub fn map_positions(&mut self, mut f: impl FnMut(Position) -> Position) {
        for selection in &mut self.items {
            selection.anchor = f(selection.anchor);
            selection.active = f(selection.active);
        }
        self.normalize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, ch: u32) -> Position {
        Position::new(line, ch)
    }

    #[test]
    fn overlapping_selections_merge() {
        let set = CursorSet::new(
            vec![
                Selection::new(pos(0, 0), pos(0, 4)),
                Selection::new(pos(0, 3), pos(0, 6)),
                Selection::cursor(pos(2, 0)),
            ],
            0,
        );
        assert_eq!(set.len(), 2);
        assert_eq!(set.items()[0].start(), pos(0, 0));
        assert_eq!(set.items()[0].end(), pos(0, 6));
    }

    #[test]
    fn primary_survives_normalize() {
        let set = CursorSet::new(
            vec![Selection::cursor(pos(4, 0)), Selection::cursor(pos(1, 0))],
            0,
        );
        assert_eq!(set.primary(), Selection::cursor(pos(4, 0)));
    }

    #[test]
    fn add_cursor_above_clamps_column() {
        let mut set = CursorSet::single(Selection::cursor(pos(2, 10)));
        set.add_cursor_above_below(-1, |_| 3);
        assert_eq!(set.len(), 2);
        assert!(set.items().contains(&Selection::cursor(pos(1, 3))));
    }

    #[test]
    fn reversed_selection_reports_bounds() {
        let s = Selection::new(pos(1, 5), pos(0, 2));
        assert!(s.reversed());
        assert_eq!(s.start(), pos(0, 2));
        assert_eq!(s.end(), pos(1, 5));
    }
}
