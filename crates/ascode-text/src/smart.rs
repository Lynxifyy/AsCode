//! Smart selection: grow and shrink a selection by word, bracket, quote, line
//! and then the whole document.
//!
//! Offsets are char indices. `scopes` lists every candidate in the document
//! smallest first; `expand` then picks the smallest one that strictly contains
//! the current selection and `shrink` the largest one inside it.

use std::collections::HashMap;

fn line_bounds(chars: &[char], offset: usize) -> (usize, usize, usize) {
    let mut start = 0;
    for index in (0..offset.min(chars.len())).rev() {
        if chars[index] == '\n' {
            start = index + 1;
            break;
        }
    }
    let mut end = chars.len();
    for (index, &c) in chars.iter().enumerate().skip(offset) {
        if c == '\n' {
            end = index;
            break;
        }
    }
    (start, end, end + 1)
}

fn word_bounds(chars: &[char], offset: usize) -> Option<(usize, usize)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let inside = chars
        .get(offset)
        .copied()
        .filter(|&c| is_word(c))
        .or_else(|| {
            offset
                .checked_sub(1)
                .and_then(|i| chars.get(i))
                .copied()
                .filter(|&c| is_word(c))
        })?;
    let mut start = offset.min(chars.len());
    if !chars.get(start).map(|&c| is_word(c)).unwrap_or(false) {
        start -= 1;
    }
    let mut end = start;
    while start > 0 && is_word(chars[start - 1]) {
        start -= 1;
    }
    while end + 1 < chars.len() && is_word(chars[end + 1]) {
        end += 1;
    }
    if !is_word(inside) {
        return None;
    }
    Some((start, end + 1))
}

fn bracket_pairs(chars: &[char]) -> Vec<(usize, usize)> {
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut pairs = Vec::new();
    for (index, &c) in chars.iter().enumerate() {
        match c {
            '(' | '[' | '{' => stack.push((c, index)),
            ')' | ']' | '}' => {
                let want = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if let Some(position) = stack.iter().rposition(|(open, _)| *open == want) {
                    let (_, open) = stack.remove(position);
                    pairs.push((open, index));
                }
            }
            _ => {}
        }
    }
    pairs
}

fn quote_pairs(chars: &[char]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut open: HashMap<char, usize> = HashMap::new();
    let mut escaped = false;
    for (index, &c) in chars.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' | '\'' => {
                if let Some(start) = open.remove(&c) {
                    pairs.push((start, index));
                } else {
                    open.insert(c, index);
                }
            }
            '\n' => open.clear(),
            _ => {}
        }
    }
    pairs
}

/// Candidate selections, smallest first. `end` is unused today: the ladder is
/// anchored at `start` and the callers filter by the full selection.
pub fn scopes(text: &str, start: usize, _end: usize) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut scopes = Vec::new();
    if let Some((word_start, word_end)) = word_bounds(&chars, start) {
        scopes.push((word_start, word_end));
    }
    for (open, close) in bracket_pairs(&chars).into_iter().chain(quote_pairs(&chars)) {
        scopes.push((open + 1, close));
        scopes.push((open, close + 1));
    }
    let (line_start, line_end, with_newline) = line_bounds(&chars, start);
    let indent = chars[line_start..line_end]
        .iter()
        .take_while(|c| c.is_whitespace())
        .count();
    scopes.push((line_start + indent, line_end));
    scopes.push((line_start + indent, with_newline.min(chars.len())));
    scopes.push((0, chars.len()));
    scopes.sort_by_key(|(a, b)| b - a);
    scopes.dedup();
    scopes
}

/// The smallest scope that strictly contains the current selection.
pub fn expand(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    scopes(text, start, end)
        .into_iter()
        .find(|&(a, b)| a <= start && end <= b && (a < start || end < b))
}

/// The largest scope strictly inside the current selection.
pub fn shrink(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    scopes(text, start, end)
        .into_iter()
        .filter(|&(a, b)| start <= a && b <= end && (a > start || b < end))
        .max_by_key(|(a, b)| b - a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, needle: &str) -> usize {
        let byte = text.find(needle).expect("needle");
        text[..byte].chars().count()
    }

    fn slice(text: &str, scope: (usize, usize)) -> String {
        text.chars().skip(scope.0).take(scope.1 - scope.0).collect()
    }

    #[test]
    fn expands_word_then_brackets_then_call_then_line() {
        let text = "let v = foo(bar[baz]);\nnext";
        let caret = at(text, "baz") + 1;
        let word = expand(text, caret, caret).expect("word");
        assert_eq!(slice(text, word), "baz");
        let brackets = expand(text, word.0, word.1).expect("brackets");
        assert_eq!(slice(text, brackets), "[baz]");
        let argument = expand(text, brackets.0, brackets.1).expect("argument");
        assert_eq!(slice(text, argument), "bar[baz]");
        let call = expand(text, argument.0, argument.1).expect("call");
        assert_eq!(slice(text, call), "(bar[baz])");
        let line = expand(text, call.0, call.1).expect("line");
        assert_eq!(slice(text, line), "let v = foo(bar[baz]);");
    }

    #[test]
    fn expands_into_a_quoted_string() {
        let text = "let s = \"hello world\";\n";
        let caret = at(text, "hello") + 1;
        let word = expand(text, caret, caret).expect("word");
        assert_eq!(slice(text, word), "hello");
        let contents = expand(text, word.0, word.1).expect("contents");
        assert_eq!(slice(text, contents), "hello world");
        let quoted = expand(text, contents.0, contents.1).expect("quotes");
        assert_eq!(slice(text, quoted), "\"hello world\"");
    }

    #[test]
    fn expands_multiline_brackets() {
        let text = "fn f() {\n    a;\n}\n";
        let caret = at(text, "a;");
        let word = expand(text, caret, caret).expect("word");
        assert_eq!(slice(text, word), "a");
        let statement = expand(text, word.0, word.1).expect("statement");
        assert_eq!(slice(text, statement), "a;");
        let line = expand(text, statement.0, statement.1).expect("line");
        assert_eq!(slice(text, line), "a;\n");
        let block = expand(text, line.0, line.1).expect("block");
        assert_eq!(slice(text, block), "\n    a;\n");
    }

    #[test]
    fn shrinks_back_to_the_bracket_contents() {
        let text = "let v = foo(bar[baz]);\n";
        let call = (at(text, "foo"), at(text, "foo") + 13);
        assert_eq!(slice(text, call), "foo(bar[baz])");
        let inner = shrink(text, call.0, call.1).expect("inner");
        assert_eq!(slice(text, inner), "(bar[baz])");
        let argument = shrink(text, inner.0, inner.1).expect("argument");
        assert_eq!(slice(text, argument), "bar[baz]");
        let tighter = shrink(text, argument.0, argument.1).expect("tighter");
        assert_eq!(slice(text, tighter), "[baz]");
    }

    #[test]
    fn a_caret_in_prose_expands_to_the_line() {
        let text = "just some words\nmore";
        let caret = at(text, "words");
        let word = expand(text, caret, caret).expect("word");
        assert_eq!(slice(text, word), "words");
        let line = expand(text, word.0, word.1).expect("line");
        assert_eq!(slice(text, line), "just some words");
    }
}
