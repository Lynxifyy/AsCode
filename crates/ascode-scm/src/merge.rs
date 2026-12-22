//! Merge conflict parsing and resolution.
//!
//! Only the markers are involved: `<<<<<<<`, the current side, an optional
//! `|||||||` base (diff3), `=======`, the incoming side and `>>>>>>>`. The
//! resolver replaces one conflict with the chosen lines and leaves the rest of
//! the file byte for byte.

/// Which side a merge editor keeps for one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// Leave the markers in place.
    #[default]
    Unresolved,
    Current,
    Incoming,
    /// Current lines followed by incoming lines.
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The lines under `<<<<<<<`: this branch.
    Current,
    /// The lines under `=======`: the branch being merged in.
    Incoming,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Line index of `<<<<<<<`.
    pub start: usize,
    /// Line index of `=======`.
    pub separator: usize,
    /// Line index of `>>>>>>>`.
    pub end: usize,
    pub current: Vec<String>,
    pub incoming: Vec<String>,
    /// Present with `merge.conflictStyle = diff3`.
    pub base: Vec<String>,
}

impl Conflict {
    /// The number of lines the conflict covers, markers included.
    pub fn line_count(&self) -> usize {
        self.end - self.start + 1
    }
}

fn marker(line: &str) -> Option<&str> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    ["<<<<<<<", "|||||||", "=======", ">>>>>>>"]
        .into_iter()
        .find(|marker| trimmed.starts_with(marker))
}

/// Every conflict in `text`, in file order. A malformed block (missing
/// `=======` or `>>>>>>>`) is skipped rather than guessed at.
pub fn conflicts(text: &str) -> Vec<Conflict> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if marker(lines[index]) != Some("<<<<<<<") {
            index += 1;
            continue;
        }
        let mut current = Vec::new();
        let mut base = Vec::new();
        let mut incoming = Vec::new();
        let mut separator = None;
        let mut end = None;
        let mut cursor = index + 1;
        let mut in_base = false;
        while cursor < lines.len() {
            match marker(lines[cursor]) {
                Some("|||||||") if separator.is_none() => in_base = true,
                Some("=======") if separator.is_none() => {
                    in_base = false;
                    separator = Some(cursor);
                }
                Some(">>>>>>>") => {
                    end = Some(cursor);
                    break;
                }
                Some("<<<<<<<") => break,
                _ => {
                    let line = lines[cursor].to_string();
                    match separator {
                        None if in_base => base.push(line),
                        None => current.push(line),
                        Some(_) => incoming.push(line),
                    }
                }
            }
            cursor += 1;
        }
        match (separator, end) {
            (Some(separator), Some(end)) => {
                found.push(Conflict {
                    start: index,
                    separator,
                    end,
                    current,
                    incoming,
                    base,
                });
                index = end + 1;
            }
            _ => index += 1,
        }
    }
    found
}

/// `text` with conflict `index` replaced by one side, or by both sides in
/// current-then-incoming order. `None` when the index is out of range.
pub fn resolve(text: &str, index: usize, side: Option<Side>) -> Option<String> {
    let conflict = conflicts(text).get(index).cloned()?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len());
    for line in &lines[..conflict.start] {
        out.push_str(line);
    }
    let chosen: Vec<String> = match side {
        Some(Side::Current) => conflict.current.clone(),
        Some(Side::Incoming) => conflict.incoming.clone(),
        None => conflict
            .current
            .iter()
            .chain(conflict.incoming.iter())
            .cloned()
            .collect(),
    };
    for line in chosen {
        out.push_str(&line);
    }
    for line in &lines[conflict.end + 1..] {
        out.push_str(line);
    }
    Some(out)
}

/// Apply `choices` to `text`, one per conflict. Unresolved conflicts keep their
/// markers. Returns the result and how many conflicts are still open.
pub fn render(text: &str, choices: &[Choice]) -> (String, usize) {
    let conflicts = conflicts(text);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut unresolved = 0;
    for (index, conflict) in conflicts.iter().enumerate() {
        for line in &lines[cursor..conflict.start] {
            out.push_str(line);
        }
        let choice = choices.get(index).copied().unwrap_or_default();
        match choice {
            Choice::Current => {
                for line in &conflict.current {
                    out.push_str(line);
                }
            }
            Choice::Incoming => {
                for line in &conflict.incoming {
                    out.push_str(line);
                }
            }
            Choice::Both => {
                for line in conflict.current.iter().chain(conflict.incoming.iter()) {
                    out.push_str(line);
                }
            }
            Choice::Unresolved => {
                unresolved += 1;
                for line in &lines[conflict.start..=conflict.end] {
                    out.push_str(line);
                }
            }
        }
        cursor = conflict.end + 1;
    }
    for line in &lines[cursor..] {
        out.push_str(line);
    }
    (out, unresolved)
}

/// Index of the conflict a line belongs to, markers included.
pub fn conflict_at(conflicts: &[Conflict], line: usize) -> Option<usize> {
    conflicts
        .iter()
        .position(|conflict| conflict.start <= line && line <= conflict.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFLICT: &str = "before\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feature\n after";

    #[test]
    fn finds_the_sides_and_positions() {
        let found = conflicts(CONFLICT);
        assert_eq!(found.len(), 1);
        let conflict = &found[0];
        assert_eq!(conflict.start, 1);
        assert_eq!(conflict.separator, 3);
        assert_eq!(conflict.end, 5);
        assert_eq!(conflict.current, ["ours\n"]);
        assert_eq!(conflict.incoming, ["theirs\n"]);
        assert_eq!(conflict.base, Vec::<String>::new());
    }

    #[test]
    fn resolves_each_side_and_both() {
        assert_eq!(
            resolve(CONFLICT, 0, Some(Side::Current)).unwrap(),
            "before\nours\n after"
        );
        assert_eq!(
            resolve(CONFLICT, 0, Some(Side::Incoming)).unwrap(),
            "before\ntheirs\n after"
        );
        assert_eq!(
            resolve(CONFLICT, 0, None).unwrap(),
            "before\nours\ntheirs\n after"
        );
        assert_eq!(resolve(CONFLICT, 3, None), None);
    }

    #[test]
    fn a_diff3_base_is_skipped() {
        let text = "<<<<<<< HEAD\na\n||||||| base\nb\n=======\nc\n>>>>>>> x\n";
        let found = conflicts(text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].base, ["b\n"]);
        assert_eq!(resolve(text, 0, Some(Side::Incoming)).unwrap(), "c\n");
    }

    #[test]
    fn malformed_blocks_are_left_alone() {
        let text = "<<<<<<< HEAD\nours\n";
        assert!(conflicts(text).is_empty());
        assert_eq!(resolve(text, 0, Some(Side::Current)), None);
    }

    #[test]
    fn render_keeps_markers_for_unresolved_conflicts() {
        let text =
            "<<<<<<< a\n1\n=======\n2\n>>>>>>> b\nmid\n<<<<<<< a\n3\n=======\n4\n>>>>>>> b\n";
        let (out, open) = render(text, &[Choice::Current, Choice::Unresolved]);
        assert_eq!(out, "1\nmid\n<<<<<<< a\n3\n=======\n4\n>>>>>>> b\n");
        assert_eq!(open, 1);
        let (out, open) = render(text, &[Choice::Both, Choice::Incoming]);
        assert_eq!(out, "1\n2\nmid\n4\n");
        assert_eq!(open, 0);
    }

    #[test]
    fn render_without_choices_leaves_everything_alone() {
        let text = "a\n<<<<<<< x\n1\n=======\n2\n>>>>>>> y\nb\n";
        let (out, open) = render(text, &[]);
        assert_eq!(out, text);
        assert_eq!(open, 1);
    }

    #[test]
    fn conflict_at_finds_the_block() {
        let text = "a\n<<<<<<< x\n1\n=======\n2\n>>>>>>> y\nb\n";
        let found = conflicts(text);
        assert_eq!(conflict_at(&found, 0), None);
        assert_eq!(conflict_at(&found, 3), Some(0));
        assert_eq!(conflict_at(&found, 5), Some(0));
        assert_eq!(conflict_at(&found, 7), None);
    }

    #[test]
    fn two_conflicts_resolve_independently() {
        let text =
            "<<<<<<< a\n1\n=======\n2\n>>>>>>> b\nmid\n<<<<<<< a\n3\n=======\n4\n>>>>>>> b\n";
        assert_eq!(conflicts(text).len(), 2);
        assert_eq!(
            resolve(text, 1, Some(Side::Incoming)).unwrap(),
            "<<<<<<< a\n1\n=======\n2\n>>>>>>> b\nmid\n4\n"
        );
    }
}
