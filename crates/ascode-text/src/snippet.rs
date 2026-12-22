//! Snippet expansion: tabstops, placeholders and choices.
//!
//! A snippet body is the text a completion item inserts, with markers that
//! survive into the editor as navigation targets:
//!
//! * `$1`, `$2`, … a tabstop; `$0` is the final caret position.
//! * `${1:name}` a tabstop with placeholder text that is selected on arrival.
//! * `${1|a,b,c|}` a choice tabstop; the first option is inserted.
//! * `\$`, `\\` escape a literal marker character.
//!
//! Transforms (`${1/regex/format/}`) and variables (`$TM_FILENAME`) need a
//! runtime context that a plain buffer does not have, so they are left as
//! literal text instead of silently expanding to something wrong.

/// One navigation target, as char offsets into the expanded text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tabstop {
    pub index: u32,
    pub start: usize,
    pub end: usize,
}

impl Tabstop {
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// The result of expanding a snippet body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    /// Text with every marker removed.
    pub text: String,
    /// Navigation order: numbered tabstops ascending, `$0` last. Always
    /// contains at least the final caret.
    pub tabstops: Vec<Tabstop>,
}

impl Expansion {
    /// The first target the caret should land on after insertion.
    pub fn first(&self) -> Tabstop {
        self.tabstops[0]
    }
}

/// Expand `body`, dropping markers and recording where each tabstop lands.
pub fn expand(body: &str) -> Expansion {
    let chars: Vec<char> = body.chars().collect();
    let mut scanner = Scanner {
        chars: &chars,
        at: 0,
        out: String::new(),
        out_chars: 0,
        stops: Vec::new(),
    };
    scanner.run(None);
    let mut stops = scanner.stops;
    if !stops.iter().any(|stop| stop.index == 0) {
        stops.push(Tabstop {
            index: 0,
            start: scanner.out_chars,
            end: scanner.out_chars,
        });
    }
    stops.sort_by_key(|stop| (stop.index == 0, stop.index));
    Expansion {
        text: scanner.out,
        tabstops: stops,
    }
}

struct Scanner<'a> {
    chars: &'a [char],
    at: usize,
    out: String,
    out_chars: usize,
    stops: Vec<Tabstop>,
}

impl Scanner<'_> {
    /// Scan until the end, or until the `}` closing an enclosing `${n:…}`
    /// placeholder when `closing` is set.
    fn run(&mut self, closing: Option<u32>) {
        while self.at < self.chars.len() {
            let c = self.chars[self.at];
            match c {
                '\\' => {
                    self.at += 1;
                    if let Some(next) = self.chars.get(self.at).copied() {
                        self.push(next);
                        self.at += 1;
                    }
                }
                '$' => self.dollar(),
                '}' if closing.is_some() => {
                    self.at += 1;
                    return;
                }
                _ => {
                    self.push(c);
                    self.at += 1;
                }
            }
        }
    }

    fn push(&mut self, c: char) {
        self.out.push(c);
        self.out_chars += 1;
    }

    fn push_str(&mut self, text: &str) {
        self.out.push_str(text);
        self.out_chars += text.chars().count();
    }

    fn dollar(&mut self) {
        let start_at = self.at;
        self.at += 1;
        let Some(next) = self.chars.get(self.at).copied() else {
            self.push('$');
            return;
        };
        if next.is_ascii_digit() {
            let index = self.read_number();
            let at = self.out_chars;
            self.stops.push(Tabstop {
                index,
                start: at,
                end: at,
            });
            return;
        }
        if next != '{' {
            // Not a marker we understand; keep the dollar sign.
            self.push('$');
            self.at = start_at + 1;
            return;
        }
        self.at += 1; // '{'
        let Some(first) = self.chars.get(self.at).copied() else {
            self.push('$');
            self.push('{');
            return;
        };
        if first.is_ascii_digit() {
            let index = self.read_number();
            match self.chars.get(self.at).copied() {
                Some('}') => {
                    self.at += 1;
                    let at = self.out_chars;
                    self.stops.push(Tabstop {
                        index,
                        start: at,
                        end: at,
                    });
                }
                Some(':') => {
                    self.at += 1;
                    let start = self.out_chars;
                    self.run(Some(index));
                    let end = self.out_chars;
                    self.stops.push(Tabstop { index, start, end });
                }
                Some('|') => {
                    self.at += 1;
                    let choice = self.read_choice();
                    if self.chars.get(self.at) == Some(&'}') {
                        self.at += 1;
                    }
                    let start = self.out_chars;
                    self.push_str(&choice);
                    let end = self.out_chars;
                    self.stops.push(Tabstop { index, start, end });
                }
                _ => {
                    // Malformed marker: emit what we consumed literally.
                    self.push_str(&format!("${{{index}"));
                }
            }
            return;
        }
        // `${VAR}` or a transform. Neither has a buffer-level meaning, so the
        // marker is copied through unchanged.
        self.at = start_at;
        self.push('$');
        self.at += 1;
    }

    fn read_number(&mut self) -> u32 {
        let mut value = 0u32;
        while let Some(c) = self.chars.get(self.at).copied() {
            let Some(digit) = c.to_digit(10) else {
                break;
            };
            value = value.saturating_mul(10).saturating_add(digit);
            self.at += 1;
        }
        value
    }

    /// Read `a,b,c|` and return the first option.
    fn read_choice(&mut self) -> String {
        let mut first = String::new();
        let mut in_first = true;
        while let Some(c) = self.chars.get(self.at).copied() {
            self.at += 1;
            match c {
                '|' => break,
                ',' => in_first = false,
                '\\' => {
                    if let Some(next) = self.chars.get(self.at).copied() {
                        self.at += 1;
                        if in_first {
                            first.push(next);
                        }
                    }
                }
                _ => {
                    if in_first {
                        first.push(c);
                    }
                }
            }
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(body: &str) -> Vec<(u32, usize, usize)> {
        expand(body)
            .tabstops
            .into_iter()
            .map(|stop| (stop.index, stop.start, stop.end))
            .collect()
    }

    #[test]
    fn plain_text_gets_a_final_caret() {
        let expansion = expand("let x = 1;");
        assert_eq!(expansion.text, "let x = 1;");
        assert_eq!(
            expansion.tabstops,
            vec![Tabstop {
                index: 0,
                start: 10,
                end: 10
            }]
        );
    }

    #[test]
    fn placeholder_is_selected_on_arrival() {
        let expansion = expand("fn ${1:name}() {\n    $0\n}");
        assert_eq!(expansion.text, "fn name() {\n    \n}");
        assert_eq!(
            expansion.tabstops[0],
            Tabstop {
                index: 1,
                start: 3,
                end: 7
            }
        );
        assert_eq!(expansion.tabstops[1].index, 0);
    }

    #[test]
    fn tabstops_navigate_in_number_order_with_final_caret_last() {
        let expansion = expand("${2:b} ${1:a} $0");
        let order: Vec<u32> = expansion.tabstops.iter().map(|s| s.index).collect();
        assert_eq!(order, vec![1, 2, 0]);
        assert_eq!(expansion.text, "b a ");
        assert_eq!(
            expansion.first(),
            Tabstop {
                index: 1,
                start: 2,
                end: 3
            }
        );
    }

    #[test]
    fn choices_insert_the_first_option() {
        let expansion = expand("${1|red,green,blue|}");
        assert_eq!(expansion.text, "red");
        assert_eq!(
            expansion.tabstops[0],
            Tabstop {
                index: 1,
                start: 0,
                end: 3
            }
        );
    }

    #[test]
    fn escapes_keep_marker_characters_literal() {
        let expansion = expand(r"cost: \$1 \{ok\}");
        assert_eq!(expansion.text, "cost: $1 {ok}");
        assert_eq!(stops(r"cost: \$1 \{ok\}"), vec![(0, 13, 13)]);
    }

    #[test]
    fn bare_and_braced_tabstops_match() {
        assert_eq!(stops("$1${1}"), vec![(1, 0, 0), (1, 0, 0), (0, 0, 0)]);
    }

    #[test]
    fn unknown_variables_are_left_alone() {
        let expansion = expand("$TM_FILENAME ${USER}");
        assert_eq!(expansion.text, "$TM_FILENAME ${USER}");
    }

    #[test]
    fn nested_placeholder_defaults_are_expanded() {
        let expansion = expand("${1:outer ${2:inner}}");
        assert_eq!(expansion.text, "outer inner");
        assert_eq!(expansion.tabstops.len(), 3);
    }
}
