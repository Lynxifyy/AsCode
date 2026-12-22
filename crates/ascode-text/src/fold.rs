//! Foldable blocks, found from indentation.
//!
//! A block starts on a line whose next non-blank line is indented deeper, and
//! ends on the last line that is still deeper than the start line. That covers
//! brace languages, Python and YAML without a parse tree.

/// A fold keeps the start line visible and hides `start + 1 ..= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fold {
    pub start: u32,
    pub end: u32,
}

impl Fold {
    pub fn hides(&self, line: u32) -> bool {
        line > self.start && line <= self.end
    }
}

fn indent(line: &str, tab_width: usize) -> usize {
    let tab_width = tab_width.max(1);
    let mut width = 0;
    for c in line.chars() {
        match c {
            ' ' => width += 1,
            '\t' => width += tab_width - (width % tab_width),
            _ => break,
        }
    }
    width
}

/// Every foldable block in `lines`, outermost blocks included. Blocks with
/// nothing to hide are left out.
pub fn candidates(lines: &[&str], tab_width: usize) -> Vec<Fold> {
    let non_blank: Vec<usize> = (0..lines.len())
        .filter(|&index| !lines[index].trim().is_empty())
        .collect();
    let mut folds = Vec::new();
    for (position, &start) in non_blank.iter().enumerate() {
        let base = indent(lines[start], tab_width);
        let Some(&next) = non_blank.get(position + 1) else {
            continue;
        };
        if indent(lines[next], tab_width) <= base {
            continue;
        }
        let mut end = next;
        for &line in &non_blank[position + 2..] {
            if indent(lines[line], tab_width) <= base {
                break;
            }
            end = line;
        }
        if end > start {
            folds.push(Fold {
                start: start as u32,
                end: end as u32,
            });
        }
    }
    folds
}

/// Whether any fold hides `line`.
pub fn hidden(folds: &[Fold], line: u32) -> bool {
    folds.iter().any(|fold| fold.hides(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_brace_blocks() {
        let text = "fn main() {\n    let x = 1;\n    if x {\n        body();\n    }\n}\n";
        let lines: Vec<&str> = text.lines().collect();
        let folds = candidates(&lines, 4);
        assert_eq!(folds[0], Fold { start: 0, end: 4 });
        assert_eq!(folds[1], Fold { start: 2, end: 3 });
    }

    #[test]
    fn finds_python_blocks() {
        let text = "def f():\n    a = 1\n    b = 2\nprint(a)\n";
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(candidates(&lines, 4), vec![Fold { start: 0, end: 2 }]);
    }

    #[test]
    fn one_line_blocks_and_flat_code_do_not_fold() {
        let text = "a\nb\nc\n";
        let lines: Vec<&str> = text.lines().collect();
        assert!(candidates(&lines, 4).is_empty());
        let text = "fn f() {}\nnext\n";
        let lines: Vec<&str> = text.lines().collect();
        assert!(candidates(&lines, 4).is_empty());
    }

    #[test]
    fn hides_only_the_inner_lines() {
        let fold = Fold { start: 3, end: 6 };
        assert!(!fold.hides(3));
        assert!(fold.hides(4));
        assert!(fold.hides(6));
        assert!(!fold.hides(7));
    }
}
