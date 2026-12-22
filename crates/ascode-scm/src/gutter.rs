//! Line-level change markers for the editor gutter.
//!
//! A unified diff already says which lines were added and removed; the gutter
//! wants that projected onto the *new* side, one entry per visible line:
//!
//! * `Added` — a line that does not exist in the index.
//! * `Modified` — a line that replaced a removed line.
//! * `Deleted` — a removed line with no replacement, drawn on the line above
//!   the gap.

use crate::diff::{Diff, DiffLineKind, Hunk};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineDecoration {
    /// Zero-based line in the new file.
    pub line: u32,
    pub kind: LineChange,
}

/// Project every hunk of `diff` onto new-side line decorations.
pub fn decorations(diff: &Diff) -> Vec<LineDecoration> {
    let mut out = Vec::new();
    for file in &diff.files {
        for hunk in &file.hunks {
            hunk_decorations(hunk, &mut out);
        }
    }
    // One marker per line; an addition wins over a deletion marker that
    // landed on the same line.
    out.sort_by_key(|decoration| (decoration.line, rank(decoration.kind)));
    out.dedup_by_key(|decoration| decoration.line);
    out
}

fn rank(kind: LineChange) -> u8 {
    match kind {
        LineChange::Modified => 0,
        LineChange::Added => 1,
        LineChange::Deleted => 2,
    }
}

fn hunk_decorations(hunk: &Hunk, out: &mut Vec<LineDecoration>) {
    let mut pending_removes = 0u32;
    let mut last_new: Option<u32> = None;
    for line in &hunk.lines {
        match line.kind {
            DiffLineKind::Remove => pending_removes += 1,
            DiffLineKind::Add => {
                let new_line = line.new_line.unwrap_or(hunk.new_start);
                let kind = if pending_removes > 0 {
                    pending_removes -= 1;
                    LineChange::Modified
                } else {
                    LineChange::Added
                };
                out.push(LineDecoration {
                    line: new_line.saturating_sub(1),
                    kind,
                });
                last_new = Some(new_line);
            }
            DiffLineKind::Context => {
                if pending_removes > 0 {
                    let anchor = last_new.or(line.new_line).unwrap_or(hunk.new_start);
                    out.push(LineDecoration {
                        line: anchor.saturating_sub(1),
                        kind: LineChange::Deleted,
                    });
                    pending_removes = 0;
                }
                last_new = line.new_line;
            }
            DiffLineKind::Marker => {}
        }
    }
    if pending_removes > 0 {
        let anchor = last_new
            .or_else(|| hunk.new_start.checked_sub(1))
            .unwrap_or(1);
        out.push(LineDecoration {
            line: anchor.saturating_sub(1),
            kind: LineChange::Deleted,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{parse, Diff};

    fn diff(body: &str) -> Diff {
        parse(body)
    }

    fn kinds(diff: &Diff) -> Vec<(u32, LineChange)> {
        decorations(diff)
            .into_iter()
            .map(|decoration| (decoration.line, decoration.kind))
            .collect()
    }

    #[test]
    fn an_added_line_is_marked() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,2 @@\n a\n+b\n",
        );
        assert_eq!(kinds(&diff), vec![(1, LineChange::Added)]);
    }

    #[test]
    fn a_replaced_line_is_modified() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,1 @@\n-a\n+b\n",
        );
        assert_eq!(kinds(&diff), vec![(0, LineChange::Modified)]);
    }

    #[test]
    fn a_removed_line_is_drawn_on_the_line_above_the_gap() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,1 @@\n-a\n b\n",
        );
        assert_eq!(kinds(&diff), vec![(0, LineChange::Deleted)]);
    }

    #[test]
    fn more_adds_than_removes_leave_the_extra_lines_added() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,3 @@\n-a\n+b\n+c\n+d\n",
        );
        assert_eq!(
            kinds(&diff),
            vec![
                (0, LineChange::Modified),
                (1, LineChange::Added),
                (2, LineChange::Added)
            ]
        );
    }

    #[test]
    fn a_pure_deletion_at_the_end_marks_the_last_line() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,1 @@\n a\n-b\n",
        );
        assert_eq!(kinds(&diff), vec![(0, LineChange::Deleted)]);
    }

    #[test]
    fn multiple_hunks_are_combined_in_line_order() {
        let diff = diff(
            "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,1 +1,2 @@\n a\n+b\n@@ -10,1 +11,1 @@\n-c\n+d\n",
        );
        assert_eq!(
            kinds(&diff),
            vec![(1, LineChange::Added), (10, LineChange::Modified)]
        );
    }
}
