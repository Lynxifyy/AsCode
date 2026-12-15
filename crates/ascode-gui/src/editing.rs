//! Editing behaviour that sits between the keyboard and the buffer:
//! auto-indent, bracket pairs and the cheap diagnostics the problems panel
//! shows without a language server.

use ascode_syntax::{TokenKind, TokenizedLine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "Error",
            Severity::Warning => "Warning",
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
                || matches!(p, '=' | '(' | '[' | '{' | ',' | ':' | ';' | '!' | '&' | '|' | '<' | '>')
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
                    out.extend(std::iter::repeat_n(' ', token.text.chars().count()));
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
        let raw = vec!["fn main() {".to_string(), "    let v = vec![1, 2];".to_string(), "}".to_string()];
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
        assert!(found.iter().any(|p| p.message.contains("mixes tabs and spaces")));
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
