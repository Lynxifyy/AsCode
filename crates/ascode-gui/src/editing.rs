//! Editing behaviour that sits between the keyboard and the buffer:
//! auto-indent, bracket pairs and the cheap diagnostics the problems panel
//! shows without a language server.

use ascode_syntax::{TokenKind, TokenizedLine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "Error",
            Severity::Warning => "Warning",
            Severity::Info => "Info",
        }
    }
}

/// One row of the problems panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub line: u32,
    pub character: u32,
    pub message: String,
    pub severity: Severity,
    /// Where the squiggle or the jump lands, in chars, relative to the line.
    pub length: u32,
}

impl Problem {
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// The leading whitespace of `line`.
pub fn indent_of(line: &str) -> &str {
    let end = line
        .char_indices()
        .find(|(_, c)| *c != ' ' && *c != '\t')
        .map(|(i, _)| i)
        .unwrap_or(line.len());
    &line[..end]
}

/// One level of indentation.
pub fn indent_unit(tab_size: u32, use_spaces: bool) -> String {
    if use_spaces {
        " ".repeat(tab_size.max(1) as usize)
    } else {
        "\t".to_string()
    }
}

/// Whether a line opens a block, i.e. the next line should be indented.
pub fn opens_block(line: &str) -> bool {
    let trimmed = line.trim_end();
    if trimmed.ends_with('{') || trimmed.ends_with('(') || trimmed.ends_with('[') {
        return true;
    }
    // Python and YAML blocks, but not Rust's `::` paths.
    if trimmed.ends_with(':') && !trimmed.ends_with("::") {
        return true;
    }
    trimmed.ends_with("=>") || trimmed.ends_with("->")
}

/// The indentation for a new line typed after `previous_line`.
pub fn auto_indent(previous_line: &str, tab_size: u32, use_spaces: bool) -> String {
    let mut out = indent_of(previous_line).to_string();
    if opens_block(previous_line) {
        out.push_str(&indent_unit(tab_size, use_spaces));
    }
    out
}

/// Indentation after removing one level, for a line that starts with a closer.
pub fn dedent(indent: &str, tab_size: u32, use_spaces: bool) -> String {
    if use_spaces {
        let unit = tab_size.max(1) as usize;
        if indent.ends_with(&" ".repeat(unit)) {
            return indent[..indent.len() - unit].to_string();
        }
        if indent.chars().all(|c| c == ' ') {
            let keep = indent.len().saturating_sub(unit);
            return " ".repeat(keep);
        }
        indent.to_string()
    } else if let Some(stripped) = indent.strip_suffix('\t') {
        stripped.to_string()
    } else {
        indent.to_string()
    }
}

/// The character that closes `open`.
pub fn closing_for(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

/// The buffer after typing, and where the caret ends up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typing {
    pub text: String,
    pub caret: usize,
}

/// Characters that close themselves: typing one in front of its own twin moves
/// the caret over it instead of inserting a second one.
fn types_over(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '"' | '\'' | '`')
}

/// Apply one batch of typed characters (and `enter`) at `caret`.
///
/// This is the whole auto-close contract: pairs close themselves, a typed
/// closer steps over the one the editor inserted, `}` on a blank line dedents,
/// and a newline copies the previous line's indent. It is a pure function so
/// the rules can be tested without an egui frame.
pub fn type_into(
    text: &str,
    caret: usize,
    typed: &[char],
    enter: bool,
    tab_size: u32,
    use_spaces: bool,
) -> Typing {
    let mut text = text.to_string();
    let mut caret = caret.min(text.chars().count());
    if enter {
        let chars: Vec<char> = text.chars().collect();
        let line_start = chars[..caret]
            .iter()
            .rposition(|c| *c == '\n')
            .map(|at| at + 1)
            .unwrap_or(0);
        let line: String = chars[line_start..caret].iter().collect();
        let indent = auto_indent(&line, tab_size, use_spaces);
        let insert = format!("\n{indent}");
        let mut new = String::with_capacity(text.len() + insert.len());
        new.extend(chars[..caret].iter());
        new.push_str(&insert);
        new.extend(chars[caret..].iter());
        text = new;
        caret += insert.chars().count();
    }
    for &c in typed {
        let chars: Vec<char> = text.chars().collect();
        caret = caret.min(chars.len());
        let line_start = chars[..caret]
            .iter()
            .rposition(|ch| *ch == '\n')
            .map(|at| at + 1)
            .unwrap_or(0);
        let line_prefix: String = chars[line_start..caret].iter().collect();
        let at_line_start = line_prefix.chars().all(|ch| ch == ' ' || ch == '\t');
        if types_over(c) && chars.get(caret) == Some(&c) {
            // Stepping over a `}` also fixes the indent of the line it closes,
            // so an auto-inserted brace ends up where a typed one would.
            if c == '}' && at_line_start && !line_prefix.is_empty() {
                let dedented = dedent(&line_prefix, tab_size, use_spaces);
                let mut new = String::with_capacity(text.len());
                new.extend(chars[..line_start].iter());
                new.push_str(&dedented);
                new.extend(chars[caret..].iter());
                text = new;
                caret = line_start + dedented.chars().count() + 1;
            } else {
                caret += 1;
            }
            continue;
        }
        if c == '}' && at_line_start && !line_prefix.is_empty() {
            let dedented = dedent(&line_prefix, tab_size, use_spaces);
            let mut new = String::with_capacity(text.len() + dedented.len() + 1);
            new.extend(chars[..line_start].iter());
            new.push_str(&dedented);
            new.push('}');
            new.extend(chars[caret..].iter());
            text = new;
            caret = line_start + dedented.chars().count() + 1;
            continue;
        }
        let closes = closing_for(c).filter(|_| should_auto_close(&text, caret, c));
        let mut new = String::with_capacity(text.len() + 2);
        new.extend(chars[..caret].iter());
        new.push(c);
        if let Some(close) = closes {
            new.push(close);
        }
        new.extend(chars[caret..].iter());
        text = new;
        caret += 1;
    }
    Typing { text, caret }
}

/// One replacement produced by typing at a cursor, in character offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedEdit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Lines worth pinning to the top of the viewport while `first` is the first
/// visible line: the indentation chain that encloses it, outermost first.
///
/// Indentation is the only signal, so this works for every language the
/// lexer knows without a parse tree, which is what sticky scroll needs.
pub fn sticky_scopes(lines: &[&str], first: usize, tab_width: usize) -> Vec<usize> {
    if first == 0 || first >= lines.len() {
        return Vec::new();
    }
    let tab_width = tab_width.max(1);
    let indent = |line: &str| -> usize {
        let mut width = 0;
        for c in line.chars() {
            match c {
                ' ' => width += 1,
                '\t' => width += tab_width - (width % tab_width),
                _ => break,
            }
        }
        width
    };
    let mut chain = Vec::new();
    let mut current = first;
    while chain.len() < 8 {
        let base = indent(lines[current]);
        let mut found = None;
        for index in (0..current).rev() {
            if lines[index].trim().is_empty() {
                continue;
            }
            if indent(lines[index]) < base {
                found = Some(index);
                break;
            }
        }
        match found {
            Some(index) => {
                chain.push(index);
                current = index;
            }
            None => break,
        }
    }
    chain.reverse();
    chain.truncate(3);
    chain
}

/// Typing an opener over a selection wraps the selection instead of replacing
/// it: `(foo)` for `foo` with `(`, `"foo"` with `"`. Returns the replacement
/// edit and the selection to leave behind (the wrapped text, still selected).
pub fn surround_selection(
    text: &str,
    start: usize,
    end: usize,
    open: char,
) -> Option<(TypedEdit, (usize, usize))> {
    let close = closing_for(open)?;
    let chars: Vec<char> = text.chars().collect();
    let (start, end) = (start.min(chars.len()), end.min(chars.len()));
    if start >= end {
        return None;
    }
    let selected: String = chars[start..end].iter().collect();
    Some((
        TypedEdit {
            start,
            end,
            text: format!("{open}{selected}{close}"),
        },
        (start + 1, end + 1),
    ))
}

/// Type `typed` at every cursor at once.
///
/// Returns the edits to apply (sorted by position) and the caret each cursor
/// ends up on, in the order the cursors came in. Rules that need to look at
/// what follows the caret — typing over a closer, auto-closing a bracket —
/// only run for a single typed character, which is what a keystroke is.
pub fn type_at_cursors(
    text: &str,
    cursors: &[(usize, usize)],
    typed: &[char],
    enter: bool,
    tab_size: u32,
    use_spaces: bool,
) -> (Vec<TypedEdit>, Vec<usize>) {
    let chars: Vec<char> = text.chars().collect();
    let mut edits = Vec::with_capacity(cursors.len());
    let mut carets = Vec::with_capacity(cursors.len());
    for &(start, end) in cursors {
        let (start, end) = (start.min(chars.len()), end.min(chars.len()));
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if enter {
            let line_start = chars[..start]
                .iter()
                .rposition(|c| *c == '\n')
                .map(|at| at + 1)
                .unwrap_or(0);
            let line: String = chars[line_start..start].iter().collect();
            let insert = format!("\n{}", auto_indent(&line, tab_size, use_spaces));
            carets.push(start + insert.chars().count());
            edits.push(TypedEdit {
                start,
                end,
                text: insert,
            });
            continue;
        }
        let mut insert: String = typed.iter().collect();
        if start == end && typed.len() == 1 {
            let c = typed[0];
            if types_over(c) && chars.get(start) == Some(&c) {
                carets.push(start + 1);
                continue;
            }
            if let Some(close) = closing_for(c).filter(|_| should_auto_close(text, start, c)) {
                insert.push(close);
            }
        }
        carets.push(start + insert.chars().count());
        edits.push(TypedEdit {
            start,
            end,
            text: insert,
        });
    }
    edits.sort_by_key(|edit| edit.start);
    (edits, carets)
}

/// Indent or outdent every line a selection touches, the way VS Code's Tab
/// and Shift+Tab behave once more than one line is selected.
///
/// Returns the edits (sorted by position) and the selection to leave behind:
/// the same span, moved by however many characters the indent changed above
/// it. Blank lines are left alone so a selection does not creep downwards.
pub fn indent_selection(
    text: &str,
    start: usize,
    end: usize,
    delta: i32,
    tab_size: u32,
    use_spaces: bool,
) -> (Vec<TypedEdit>, (usize, usize)) {
    let chars: Vec<char> = text.chars().collect();
    let (start, end) = (start.min(chars.len()), end.min(chars.len()));
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let mut edits = Vec::new();
    let mut shift_start = 0isize;
    let mut shift_end = 0isize;
    let mut line_start = chars[..start]
        .iter()
        .rposition(|c| *c == '\n')
        .map(|at| at + 1)
        .unwrap_or(0);
    loop {
        let line_end = chars[line_start..]
            .iter()
            .position(|c| *c == '\n')
            .map(|at| line_start + at)
            .unwrap_or(chars.len());
        let blank = chars[line_start..line_end]
            .iter()
            .all(|c| *c == ' ' || *c == '\t');
        if !blank {
            if delta >= 0 {
                let unit = indent_unit(tab_size, use_spaces);
                let width = unit.chars().count() as isize;
                edits.push(TypedEdit {
                    start: line_start,
                    end: line_start,
                    text: unit,
                });
                shift_end += width;
                if line_start <= start {
                    shift_start += width;
                }
            } else {
                let removed = outdent_width(&chars, line_start, tab_size);
                if removed > 0 {
                    edits.push(TypedEdit {
                        start: line_start,
                        end: line_start + removed,
                        text: String::new(),
                    });
                    shift_end -= removed as isize;
                    if line_start <= start {
                        shift_start -= removed as isize;
                    }
                }
            }
        }
        if line_end >= chars.len() || line_end + 1 >= end {
            break;
        }
        line_start = line_end + 1;
    }
    let grown: isize = edits
        .iter()
        .map(|edit| edit.text.chars().count() as isize - (edit.end - edit.start) as isize)
        .sum();
    let new_len = (chars.len() as isize + grown).max(0) as usize;
    let moved = |at: usize, shift: isize| ((at as isize + shift).max(0) as usize).min(new_len);
    (edits, (moved(start, shift_start), moved(end, shift_end)))
}

/// How many characters one outdent removes from the line starting at `at`.
fn outdent_width(chars: &[char], at: usize, tab_size: u32) -> usize {
    if chars.get(at) == Some(&'\t') {
        return 1;
    }
    let limit = tab_size.max(1) as usize;
    let mut removed = 0;
    while removed < limit && chars.get(at + removed) == Some(&' ') {
        removed += 1;
    }
    removed
}

/// Whether typing `open` at `caret` should insert the pair.
///
/// Quotes are only closed in front of whitespace, a closer or the end of the
/// line, so apostrophes in prose and lifetimes in Rust stay alone.
pub fn should_auto_close(text: &str, caret: usize, open: char) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let prev = if caret > 0 {
        chars.get(caret - 1).copied()
    } else {
        None
    };
    let next = chars.get(caret).copied();
    let opens_here = match prev {
        None => true,
        Some(p) => {
            p.is_whitespace()
                || matches!(
                    p,
                    '=' | '(' | '[' | '{' | ',' | ':' | ';' | '!' | '&' | '|' | '<' | '>'
                )
        }
    };
    match open {
        '"' | '\'' | '`' => {
            let next_ok = matches!(next, None | Some(' ') | Some('\n') | Some('\t'))
                || next.is_some_and(|c| matches!(c, ')' | ']' | '}' | ',' | ';'));
            opens_here && next_ok
        }
        _ => true,
    }
}

/// Blank out strings and comments so delimiter checks ignore them.
pub fn code_only(lines: &[TokenizedLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let mut out = String::new();
            for token in &line.tokens {
                let blank = matches!(
                    token.kind,
                    TokenKind::String | TokenKind::Comment | TokenKind::Property
                );
                if blank {
                    out.extend(std::iter::repeat(' ').take(token.text.chars().count()));
                } else {
                    out.push_str(&token.text);
                }
            }
            out
        })
        .collect()
}

/// Unbalanced brackets, trailing whitespace and mixed indentation.
pub fn problems(code: &[String], raw: &[String]) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut stack: Vec<(char, u32, u32)> = Vec::new();
    for (line_index, line) in code.iter().enumerate() {
        for (column, c) in line.chars().enumerate() {
            match c {
                '(' | '[' | '{' => stack.push((c, line_index as u32, column as u32)),
                ')' | ']' | '}' => {
                    let expected = closing_for(c).unwrap_or(c);
                    let _ = expected;
                    match stack.pop() {
                        Some((open, _, _)) if closing_for(open) == Some(c) => {}
                        Some((open, open_line, open_column)) => {
                            out.push(Problem {
                                line: line_index as u32,
                                character: column as u32,
                                message: format!(
                                    "Unmatched '{c}': the '{open}' at line {} is still open",
                                    open_line + 1
                                ),
                                severity: Severity::Error,
                                length: 1,
                            });
                            let _ = open_column;
                        }
                        None => out.push(Problem {
                            line: line_index as u32,
                            character: column as u32,
                            message: format!("Unmatched closing '{c}'"),
                            severity: Severity::Error,
                            length: 1,
                        }),
                    }
                }
                _ => {}
            }
        }
    }
    for (open, line, column) in stack {
        out.push(Problem {
            line,
            character: column,
            message: format!("Unclosed '{open}'"),
            severity: Severity::Error,
            length: 1,
        });
    }

    for (index, line) in raw.iter().enumerate() {
        if line.trim_end().len() != line.len() && !line.trim().is_empty() {
            out.push(Problem {
                line: index as u32,
                character: line.trim_end().chars().count() as u32,
                message: "Trailing whitespace".to_string(),
                severity: Severity::Warning,
                length: (line.len() - line.trim_end().len()) as u32,
            });
        }
        let indent = indent_of(line);
        if indent.contains('\t') && indent.contains(' ') {
            out.push(Problem {
                line: index as u32,
                character: 0,
                message: "Indentation mixes tabs and spaces".to_string(),
                severity: Severity::Warning,
                length: indent.chars().count() as u32,
            });
        }
    }

    out.sort_by_key(|p| (p.line, p.character));
    out
}

/// Absolute char offset of a `line`/`character` position, clamped to `text`.
pub fn char_index(text: &str, line: u32, character: u32) -> usize {
    let mut index = 0usize;
    for (current, content) in text.split('\n').enumerate() {
        if current as u32 == line {
            let width = content.chars().count();
            return index + width.min(character as usize);
        }
        index += content.chars().count() + 1;
    }
    text.chars().count()
}

/// The char range a problem covers, kept inside its own line so the box never
/// wraps onto the next one.
pub fn problem_span(text: &str, problem: &Problem) -> (usize, usize) {
    let start = char_index(text, problem.line, problem.character);
    let width = text
        .split('\n')
        .nth(problem.line as usize)
        .map(|line| line.chars().count())
        .unwrap_or(0);
    let available = width.saturating_sub(problem.character as usize).max(1);
    let length = (problem.length as usize).clamp(1, available);
    (start, start + length)
}

/// Whether `a` and `b` differ by one insertion, deletion, substitution or
/// transposition of adjacent characters, i.e. Damerau distance one.
fn one_edit_apart(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    match a.len().abs_diff(b.len()) {
        0 => {
            let diff: Vec<usize> = a
                .iter()
                .zip(&b)
                .enumerate()
                .filter(|(_, (x, y))| x != y)
                .map(|(i, _)| i)
                .collect();
            match diff.as_slice() {
                [_] => true,
                // `retrun` and `improt` are transpositions, not two typos.
                [first, second] => {
                    second == &(first + 1) && a[*first] == b[*second] && a[*second] == b[*first]
                }
                _ => false,
            }
        }
        1 => {
            let (short, long) = if a.len() < b.len() {
                (&a, &b)
            } else {
                (&b, &a)
            };
            let mut i = 0;
            while i < short.len() && short[i] == long[i] {
                i += 1;
            }
            short[i..] == long[i + 1..]
        }
        _ => false,
    }
}

/// Names the document declares itself. A declaration is the authoritative
/// spelling, so anything one edit away from it and used once is a typo.
fn declared_names(code: &[String]) -> Vec<String> {
    const DECLS: &[&str] = &[
        "fn",
        "let",
        "const",
        "struct",
        "enum",
        "trait",
        "type",
        "class",
        "def",
        "function",
        "var",
        "interface",
        "impl",
        "mod",
    ];
    let mut out = Vec::new();
    for line in code {
        let mut tokens = line.split_whitespace().peekable();
        while let Some(token) = tokens.next() {
            let bare = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            if !DECLS.contains(&bare) {
                continue;
            }
            while tokens
                .peek()
                .is_some_and(|next| matches!(*next, "mut" | "ref"))
            {
                tokens.next();
            }
            if let Some(next) = tokens.next() {
                let name: String = next
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// Identifiers one edit away from a keyword, a type, or a word the same
/// document uses consistently: `retrun`, `improt`, `pritnln`.
///
/// The five character minimum and the "used once" rule are what keep real
/// identifiers such as `form` from being reported.
pub fn keyword_typos(code: &[String], raw: &[String], known: &[&'static str]) -> Vec<Problem> {
    let mut declared = declared_names(code);
    declared.sort();
    // Occurrences are counted in the raw text: a name used again inside a
    // string is still a name the author spells that way, and counting it keeps
    // `{count}` from making `count` look like a typo of `counts`.
    let mut counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for line in raw {
        for word in line.split(|c: char| !c.is_alphanumeric() && c != '_') {
            if word.is_empty() {
                continue;
            }
            *counts.entry(word.to_string()).or_insert(0) += 1;
        }
    }
    let mut candidates: Vec<(u32, u32, String)> = Vec::new();
    for (line_index, line) in code.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if !chars[i].is_alphabetic() && chars[i] != '_' {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word.chars().count() >= 5
                && !known.contains(&word.as_str())
                && !declared.contains(&word)
            {
                candidates.push((line_index as u32, start as u32, word));
            }
        }
    }
    // Sorted so the same document always yields the same suggestion.
    let mut repeated: Vec<&String> = counts
        .iter()
        .filter(|(_, count)| **count >= 2)
        .map(|(word, _)| word)
        .collect();
    repeated.sort();
    candidates
        .into_iter()
        .filter(|(_, _, word)| counts.get(word).copied().unwrap_or(0) == 1)
        .filter_map(|(line, character, word)| {
            let best = known
                .iter()
                .copied()
                .find(|known| one_edit_apart(&word, known))
                .or_else(|| {
                    declared
                        .iter()
                        .find(|other| one_edit_apart(&word, other))
                        .map(|other| other.as_str())
                })
                .or_else(|| {
                    repeated
                        .iter()
                        .find(|other| one_edit_apart(&word, other))
                        .map(|other| other.as_str())
                })?;
            Some(Problem {
                line,
                character,
                message: format!("Unknown word '{word}'. Did you mean '{best}'?"),
                severity: Severity::Error,
                length: word.chars().count() as u32,
            })
        })
        .collect()
}

/// Find the bracket matching the one at `caret`, if the caret touches one.
///
/// Returns the two char offsets to highlight.
pub fn matching_brackets(text: &str, caret: usize) -> Option<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let is_bracket = |c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}');
    // The caret sits between characters; prefer the one before it.
    let index = if caret > 0 && is_bracket(*chars.get(caret - 1)?) {
        caret - 1
    } else if is_bracket(*chars.get(caret)?) {
        caret
    } else {
        return None;
    };
    let bracket = chars[index];
    let forward = matches!(bracket, '(' | '[' | '{');
    let counterpart = if forward {
        closing_for(bracket)?
    } else {
        match bracket {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => return None,
        }
    };
    let mut depth = 0i32;
    if forward {
        for (i, c) in chars.iter().enumerate().skip(index) {
            if *c == bracket {
                depth += 1;
            } else if *c == counterpart {
                depth -= 1;
                if depth == 0 {
                    return Some((index, i));
                }
            }
        }
    } else {
        for i in (0..=index).rev() {
            let c = chars[i];
            if c == bracket {
                depth += 1;
            } else if c == counterpart {
                depth -= 1;
                if depth == 0 {
                    return Some((i, index));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascode_syntax::Highlighter;

    /// Type one character at a time, the way the workbench feeds keystrokes.
    fn type_str(text: &str, caret: usize, input: &str) -> Typing {
        let mut out = Typing {
            text: text.to_string(),
            caret,
        };
        for c in input.chars() {
            out = type_into(&out.text, out.caret, &[c], false, 4, true);
        }
        out
    }

    #[test]
    fn sticky_scopes_follow_the_indentation_chain() {
        let text = "fn main() {\n    let x = 1;\n    if x {\n        body();\n    }\n}\n";
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(sticky_scopes(&lines, 3, 4), vec![0, 2]);
        assert_eq!(sticky_scopes(&lines, 1, 4), vec![0]);
        assert_eq!(sticky_scopes(&lines, 0, 4), Vec::<usize>::new());
        assert_eq!(sticky_scopes(&lines, 4, 4), vec![0]);
    }

    #[test]
    fn sticky_scopes_ignore_blank_lines_and_keep_three() {
        let text = "a\n  b\n\n    c\n        d\n            e\n                f\n";
        let lines: Vec<&str> = text.lines().collect();
        let scopes = sticky_scopes(&lines, 6, 4);
        assert_eq!(scopes.len(), 3);
        assert!(scopes.iter().all(|&line| line < 6));
        assert_eq!(sticky_scopes(&lines, 5, 4).len(), 3);
    }

    #[test]
    fn an_opener_wraps_the_selection() {
        let (edit, selection) = surround_selection("hello world", 6, 11, '(').expect("pair");
        assert_eq!(edit.start, 6);
        assert_eq!(edit.end, 11);
        assert_eq!(edit.text, "(world)");
        assert_eq!(selection, (7, 12));
        let (edit, _) = surround_selection("say hi", 0, 3, '"').expect("quotes");
        assert_eq!(edit.text, "\"say\"");
    }

    #[test]
    fn a_closer_or_a_caret_does_not_wrap() {
        assert_eq!(surround_selection("abc", 0, 2, ')'), None);
        assert_eq!(surround_selection("abc", 2, 2, '('), None);
        assert_eq!(surround_selection("abc", 0, 3, 'x'), None);
    }

    #[test]
    fn a_typed_closer_steps_over_the_inserted_pair() {
        let open = type_into("", 0, &['('], false, 4, true);
        assert_eq!(open.text, "()");
        assert_eq!(open.caret, 1);
        let closed = type_into(&open.text, open.caret, &[')'], false, 4, true);
        assert_eq!(closed.text, "()");
        assert_eq!(closed.caret, 2);
    }

    #[test]
    fn a_typed_quote_steps_over_the_inserted_quote() {
        let open = type_into("x = ", 4, &['"'], false, 4, true);
        assert_eq!(open.text, "x = \"\"");
        assert_eq!(open.caret, 5);
        let closed = type_into(&open.text, open.caret, &['"'], false, 4, true);
        assert_eq!(closed.text, "x = \"\"");
        assert_eq!(closed.caret, 6);
    }

    #[test]
    fn typing_a_program_leaves_exactly_what_was_typed() {
        let program = "fn main() { println!(\"hi\"); }";
        let typed = type_str("", 0, program);
        assert_eq!(typed.text, program);
        assert_eq!(typed.caret, program.chars().count());
    }

    #[test]
    fn a_closer_without_a_pair_is_inserted() {
        let typed = type_into("let x = f(", 10, &[')'], false, 4, true);
        assert_eq!(typed.text, "let x = f()");
        assert_eq!(typed.caret, 11);
    }

    #[test]
    fn stepping_over_a_brace_also_outdents_it() {
        let typed = type_into("    if x {\n        }", 19, &['}'], false, 4, true);
        assert_eq!(typed.text, "    if x {\n    }");
        assert_eq!(typed.caret, 16);
    }

    #[test]
    fn a_closing_brace_on_a_blank_line_dedents() {
        let typed = type_into("    if x {\n        ", 19, &['}'], false, 4, true);
        assert_eq!(typed.text, "    if x {\n    }");
        assert_eq!(typed.caret, 16);
    }

    #[test]
    fn enter_copies_the_indent_and_opens_a_block() {
        let typed = type_into("    if x {", 10, &[], true, 4, true);
        assert_eq!(typed.text, "    if x {\n        ");
        assert_eq!(typed.caret, 19);
    }

    #[test]
    fn a_quote_inside_a_word_is_not_closed() {
        let typed = type_into("don", 3, &['\''], false, 4, true);
        assert_eq!(typed.text, "don'");
        assert_eq!(typed.caret, 4);
    }

    fn indented(
        text: &str,
        start: usize,
        end: usize,
        delta: i32,
        spaces: bool,
    ) -> (String, (usize, usize)) {
        let (edits, after) = indent_selection(text, start, end, delta, 4, spaces);
        let mut out: Vec<char> = text.chars().collect();
        for edit in edits.iter().rev() {
            out.splice(edit.start..edit.end, edit.text.chars());
        }
        (out.into_iter().collect(), after)
    }

    #[test]
    fn tab_indents_with_spaces_and_shift_tab_outdents() {
        let (text, after) = indented("let x = 1;", 0, 0, 1, true);
        assert_eq!(text, "    let x = 1;");
        assert_eq!(after, (4, 4));
        let (back, after) = indented(&text, after.0, after.1, -1, true);
        assert_eq!(back, "let x = 1;");
        assert_eq!(after, (0, 0));
    }

    #[test]
    fn tab_uses_a_real_tab_when_spaces_are_off() {
        let (text, after) = indented("x", 0, 0, 1, false);
        assert_eq!(text, "\tx");
        assert_eq!(after, (1, 1));
        assert_eq!(indented(&text, 1, 1, -1, false).0, "x");
    }

    #[test]
    fn tab_indents_every_selected_line_and_skips_blank_ones() {
        let text = "one\ntwo\n\nthree";
        let (out, after) = indented(text, 0, 12, 1, true);
        assert_eq!(out, "    one\n    two\n\n    three");
        assert_eq!(after, (4, 24));
        let (back, after) = indented(&out, after.0, after.1, -1, true);
        assert_eq!(back, text);
        assert_eq!(after, (0, 12));
    }

    #[test]
    fn a_selection_ending_at_a_line_start_does_not_touch_that_line() {
        let text = "one\ntwo\nthree";
        let (out, _) = indented(text, 0, 4, 1, true);
        assert_eq!(out, "    one\ntwo\nthree");
        let (out, _) = indented(text, 0, 5, 1, true);
        assert_eq!(out, "    one\n    two\nthree");
    }

    #[test]
    fn indent_of_counts_leading_whitespace() {
        assert_eq!(indent_of("    let x = 1;"), "    ");
        assert_eq!(indent_of("\t\tfoo"), "\t\t");
        assert_eq!(indent_of("foo"), "");
        assert_eq!(indent_of(""), "");
    }

    #[test]
    fn blocks_are_recognised() {
        assert!(opens_block("fn main() {"));
        assert!(opens_block("if x:"));
        assert!(opens_block("match v {"));
        assert!(opens_block("let f = |x| {"));
        assert!(!opens_block("let x = 1;"));
        // A Rust path is not a Python block.
        assert!(!opens_block("use std::fmt::"));
        assert!(!opens_block("x => y"));
        assert!(opens_block("x =>"));
    }

    #[test]
    fn typing_at_cursors_inserts_at_every_one() {
        let (edits, carets) = type_at_cursors("aa\nbb", &[(0, 0), (4, 4)], &['x'], false, 4, true);
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].start, 0);
        assert_eq!(edits[1].start, 4);
        assert_eq!(carets, vec![1, 5]);

        let (edits, carets) = type_at_cursors("aa\nbb", &[(0, 2), (3, 5)], &['z'], false, 4, true);
        assert_eq!(edits[0].text, "z");
        assert_eq!((edits[0].start, edits[0].end), (0, 2));
        assert_eq!((edits[1].start, edits[1].end), (3, 5));
        assert_eq!(carets, vec![1, 4]);
    }

    #[test]
    fn typing_at_cursors_steps_over_and_closes() {
        // Both cursors sit on a closer, so nothing is inserted.
        let (edits, carets) = type_at_cursors("))", &[(0, 0), (1, 1)], &[')'], false, 4, true);
        assert!(edits.is_empty());
        assert_eq!(carets, vec![1, 2]);

        // An opener inserts its pair at each cursor.
        let (edits, _) = type_at_cursors("ab", &[(0, 0), (2, 2)], &['('], false, 4, true);
        assert_eq!(edits[0].text, "()");
        assert_eq!(edits[1].text, "()");
    }

    #[test]
    fn enter_at_cursors_keeps_the_indent() {
        let (edits, carets) =
            type_at_cursors("    one\n    two", &[(7, 7), (18, 18)], &[], true, 4, true);
        assert_eq!(edits[0].text, "\n    ");
        assert_eq!(carets, vec![12, 20]);
    }

    #[test]
    fn auto_indent_keeps_and_deepens() {
        assert_eq!(auto_indent("    let x = 1;", 4, true), "    ");
        assert_eq!(auto_indent("    if x {", 4, true), "        ");
        assert_eq!(auto_indent("if x {", 4, false), "\t");
        assert_eq!(auto_indent("", 2, true), "");
    }

    #[test]
    fn dedent_removes_one_level() {
        assert_eq!(dedent("        ", 4, true), "    ");
        assert_eq!(dedent("    ", 4, true), "");
        assert_eq!(dedent("\t\t", 4, false), "\t");
        assert_eq!(dedent("  ", 4, true), "");
    }

    #[test]
    fn quotes_only_close_in_front_of_whitespace_or_a_closer() {
        assert!(should_auto_close("", 0, '"'));
        assert!(should_auto_close("foo(", 4, '"'));
        assert!(!should_auto_close("don", 3, '\''));
        assert!(should_auto_close("x = ", 4, '\''));
    }

    #[test]
    fn balanced_code_has_no_delimiter_problems() {
        let mut h = Highlighter::for_path("a.rs");
        let raw = vec![
            "fn main() {".to_string(),
            "    let v = vec![1, 2];".to_string(),
            "}".to_string(),
        ];
        let code = code_only(&h.tokenize_all(&raw, 0));
        let found: Vec<Problem> = problems(&code, &raw)
            .into_iter()
            .filter(|p| p.is_error())
            .collect();
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn strings_and_comments_do_not_count_as_delimiters() {
        let mut h = Highlighter::for_path("a.rs");
        let raw = vec![
            "fn main() {".to_string(),
            "    let s = \"unclosed (\";".to_string(),
            "    // } stray".to_string(),
            "}".to_string(),
        ];
        let code = code_only(&h.tokenize_all(&raw, 0));
        let errors: Vec<Problem> = problems(&code, &raw)
            .into_iter()
            .filter(|p| p.is_error())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn unbalanced_delimiters_are_reported() {
        let code = vec!["fn main() {".to_string(), "    call(1, 2;".to_string()];
        let raw = code.clone();
        let found = problems(&code, &raw);
        assert!(found.iter().any(|p| p.message.contains("Unclosed '('")));
        assert!(found.iter().any(|p| p.message.contains("Unclosed '{'")));
        assert_eq!(found[0].severity, Severity::Error);
    }

    #[test]
    fn stray_closer_is_reported_at_its_position() {
        let code = vec!["let x = 1;".to_string(), "}".to_string()];
        let found = problems(&code, &code);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 1);
        assert_eq!(found[0].character, 0);
        assert!(found[0].message.contains("Unmatched closing"));
    }

    #[test]
    fn trailing_whitespace_is_a_warning() {
        let raw = vec!["let x = 1;   ".to_string()];
        let found = problems(&raw, &raw);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Warning);
        assert_eq!(found[0].character, 10);
    }

    #[test]
    fn mixed_indentation_is_a_warning() {
        let raw = vec![" \tlet x = 1;".to_string()];
        let found = problems(&raw, &raw);
        assert!(found
            .iter()
            .any(|p| p.message.contains("mixes tabs and spaces")));
    }

    #[test]
    fn matching_brackets_walks_nesting() {
        let text = "f(a, (b), c)";
        // Caret just after the opening paren of f(.
        assert_eq!(matching_brackets(text, 1), Some((1, 11)));
        // Caret on the inner opening paren.
        assert_eq!(matching_brackets(text, 5), Some((5, 7)));
        // Caret after the inner closing paren.
        assert_eq!(matching_brackets(text, 8), Some((5, 7)));
        assert_eq!(matching_brackets("no brackets", 4), None);
    }

    #[test]
    fn unclosed_bracket_has_no_match() {
        assert_eq!(matching_brackets("f(a", 1), None);
    }
}

#[cfg(test)]
mod span_tests {
    use super::*;

    #[test]
    fn char_index_counts_across_lines() {
        let text = "abc\ndefg\nhi";
        assert_eq!(char_index(text, 0, 1), 1);
        assert_eq!(char_index(text, 1, 0), 4);
        assert_eq!(char_index(text, 2, 2), 11);
        assert_eq!(char_index(text, 2, 99), 11);
        assert_eq!(char_index(text, 9, 0), 11);
    }

    #[test]
    fn span_stays_on_its_line() {
        let text = "fn main() {\n    let x = 1;\n}";
        let problem = Problem {
            line: 1,
            character: 14,
            message: String::new(),
            severity: Severity::Warning,
            length: 40,
        };
        let (start, end) = problem_span(text, &problem);
        assert_eq!(start, 12 + 14);
        assert_eq!(end, 12 + 15);
    }

    #[test]
    fn typos_are_one_edit_from_a_keyword() {
        let known: &[&'static str] = &["return", "import", "function", "const"];
        let code = vec!["retrun x;".to_string()];
        let found = keyword_typos(&code, &code, known);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].character, 0);
        assert_eq!(found[0].length, 6);
        assert!(found[0].message.contains("return"));
    }

    #[test]
    fn a_word_used_twice_is_not_a_typo() {
        let known: &[&'static str] = &["return"];
        let code = vec!["retrun = 1;".to_string(), "retrun = 2;".to_string()];
        assert!(keyword_typos(&code, &code, known).is_empty());
    }

    #[test]
    fn short_words_are_left_alone() {
        let known: &[&'static str] = &["for", "fn"];
        let code = vec!["form".to_string(), "fun".to_string()];
        assert!(keyword_typos(&code, &code, known).is_empty());
    }
}

#[cfg(test)]
mod typo_neighbour_tests {
    use super::*;

    #[test]
    fn a_misspelled_identifier_is_matched_against_the_documents_own_words() {
        let code = vec![
            "println!(\"a\");".to_string(),
            "println!(\"b\");".to_string(),
            "pritnln!(\"c\");".to_string(),
        ];
        let found = keyword_typos(&code, &code, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 2);
        assert!(found[0].message.contains("println"));
    }

    #[test]
    fn one_off_words_are_not_reported() {
        let code = vec!["alpha beta gamma".to_string()];
        assert!(keyword_typos(&code, &code, &[]).is_empty());
    }
}

#[cfg(test)]
mod typo_declaration_tests {
    use super::*;

    #[test]
    fn a_call_that_misses_a_declared_name_is_a_typo() {
        let code = vec![
            "fn calculate_total(a: i32) -> i32 {".to_string(),
            "    a".to_string(),
            "}".to_string(),
            "let total = calcluate_total(1);".to_string(),
        ];
        let found = keyword_typos(&code, &code, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 3);
        assert!(found[0].message.contains("calculate_total"));
    }

    #[test]
    fn declarations_are_not_typos_of_each_other() {
        let code = vec!["fn foo_bar() {}".to_string(), "fn foo_baz() {}".to_string()];
        assert!(keyword_typos(&code, &code, &[]).is_empty());
    }
}

#[cfg(test)]
mod typo_string_tests {
    use super::*;

    #[test]
    fn a_name_used_again_inside_a_string_is_not_a_typo() {
        let code = vec![
            "let counts = 1;".to_string(),
            "for (word, count) in &counts {".to_string(),
            "    println!(\"         \");".to_string(),
        ];
        let raw = vec![
            "let counts = 1;".to_string(),
            "for (word, count) in &counts {".to_string(),
            "    println!(\"{count}\");".to_string(),
        ];
        assert!(keyword_typos(&code, &raw, &[]).is_empty());
    }
}
