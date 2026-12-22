//! Bracket matching for the editor: find the bracket beside the caret and the
//! bracket that closes (or opens) it.
//!
//! Offsets are char indices into the text, which is what the editor uses for
//! carets and for galley positions. Nesting of the same kind is counted; other
//! kinds are ignored, so `(]` is not a pair.

/// A matched bracket pair, as char offsets into the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BracketPair {
    pub open: usize,
    pub close: usize,
}

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// The pair around `caret`: the bracket just after it wins over the one just
/// before, matching VS Code, so a caret between `()` sees the `)` and finds
/// the `(` behind it.
pub fn matching(text: &str, caret: usize) -> Option<BracketPair> {
    let chars: Vec<char> = text.chars().collect();
    let candidates = [Some(caret), caret.checked_sub(1)];
    for index in candidates.into_iter().flatten() {
        let Some(&ch) = chars.get(index) else {
            continue;
        };
        for (open, close) in PAIRS {
            if ch == open {
                let mut depth = 0usize;
                for (offset, &next) in chars.iter().enumerate().skip(index) {
                    if next == open {
                        depth += 1;
                    } else if next == close {
                        depth -= 1;
                        if depth == 0 {
                            return Some(BracketPair {
                                open: index,
                                close: offset,
                            });
                        }
                    }
                }
                return None;
            }
            if ch == close {
                let mut depth = 0usize;
                for offset in (0..=index).rev() {
                    if chars[offset] == close {
                        depth += 1;
                    } else if chars[offset] == open {
                        depth -= 1;
                        if depth == 0 {
                            return Some(BracketPair {
                                open: offset,
                                close: index,
                            });
                        }
                    }
                }
                return None;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_pair_before_the_caret() {
        let text = "fn main() {}";
        assert_eq!(matching(text, 9), Some(BracketPair { open: 7, close: 8 }));
    }

    #[test]
    fn finds_the_pair_after_the_caret() {
        assert_eq!(
            matching("fn main() {}", 7),
            Some(BracketPair { open: 7, close: 8 })
        );
    }

    #[test]
    fn counts_nesting_of_the_same_kind() {
        assert_eq!(
            matching("([{}])", 0),
            Some(BracketPair { open: 0, close: 5 })
        );
        assert_eq!(
            matching("([{}])", 1),
            Some(BracketPair { open: 1, close: 4 })
        );
    }

    #[test]
    fn ignores_other_kinds() {
        assert_eq!(matching("(]", 0), None);
    }

    #[test]
    fn unmatched_and_non_brackets_are_none() {
        assert_eq!(matching("((", 0), None);
        assert_eq!(matching("fn main", 2), None);
        assert_eq!(matching("", 0), None);
    }
}
