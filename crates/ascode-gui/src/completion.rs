//! The engine behind the editor's suggestion popup.
//!
//! It is deliberately dependency-free and language-agnostic: the syntax crate
//! supplies keywords and types, the document supplies declarations and words,
//! and a table of snippets supplies the rest. Everything here is a pure
//! function of the text and the caret, which keeps it testable without a
//! window.

use ascode_text::snippet;

/// What a suggestion is, which decides its icon and its sort weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Keyword,
    Type,
    Function,
    Variable,
    Constant,
    Module,
    Snippet,
    Text,
}

impl Kind {
    /// The one-word label shown on the right of the row.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Keyword => "keyword",
            Kind::Type => "type",
            Kind::Function => "function",
            Kind::Variable => "variable",
            Kind::Constant => "constant",
            Kind::Module => "module",
            Kind::Snippet => "snippet",
            Kind::Text => "text",
        }
    }

    /// Two-letter badge drawn in the popup, like VS Code's codicons.
    pub fn badge(self) -> &'static str {
        match self {
            Kind::Keyword => "kw",
            Kind::Type => "ty",
            Kind::Function => "fn",
            Kind::Variable => "va",
            Kind::Constant => "co",
            Kind::Module => "mo",
            Kind::Snippet => "sn",
            Kind::Text => "tx",
        }
    }

    /// Lower sorts first when scores tie: a keyword beats a word that merely
    /// appears in the file.
    fn weight(self) -> u8 {
        match self {
            Kind::Keyword => 0,
            Kind::Snippet => 1,
            Kind::Type => 2,
            Kind::Function => 3,
            Kind::Constant => 4,
            Kind::Variable => 5,
            Kind::Module => 6,
            Kind::Text => 7,
        }
    }
}

/// One row of the popup.
#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    /// Text inserted when the item is accepted. `$0` marks where the caret
    /// lands afterwards, which is how snippets get a body to type into.
    pub insert: String,
    pub kind: Kind,
    pub detail: String,
}

impl Item {
    fn new(label: &str, kind: Kind) -> Self {
        Item {
            label: label.to_string(),
            insert: label.to_string(),
            kind,
            detail: kind.label().to_string(),
        }
    }

    fn with_insert(mut self, insert: &str) -> Self {
        self.insert = insert.to_string();
        self
    }

    fn with_detail(mut self, detail: &str) -> Self {
        self.detail = detail.to_string();
        self
    }

    fn expansion(&self) -> snippet::Expansion {
        snippet::expand(&self.insert)
    }

    /// The snippet body expanded: markers removed and placeholders in place.
    #[cfg(test)]
    pub fn insertion(&self) -> String {
        self.expansion().text
    }

    /// Navigation targets, as char offsets into `insertion()`.
    #[cfg(test)]
    pub fn tabstops(&self) -> Vec<snippet::Tabstop> {
        self.expansion().tabstops
    }
}

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier ending at `caret`, as `(start char index, text)`.
///
/// `caret` is a char index into `text`, the same unit egui reports for the
/// text cursor.
pub fn prefix_at(text: &str, caret: usize) -> (usize, String) {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let mut start = caret;
    while start > 0 && is_word_char(chars[start - 1]) {
        start -= 1;
    }
    (start, chars[start..caret].iter().collect())
}

/// Whether the caret sits somewhere completion should fire automatically.
pub fn triggers_on(c: char) -> bool {
    is_word_char(c)
}

/// Fuzzy match of `candidate` against `prefix`.
///
/// Returns `None` when the candidate does not contain the prefix's characters
/// in order, otherwise a score where lower is better: 0 for an exact
/// case-sensitive prefix, 1 for a case-insensitive prefix, 2 for a
/// case-insensitive prefix on a word boundary (camel case) and 3 or more for a
/// subsequence, penalised by how spread out the match is.
pub fn score(candidate: &str, prefix: &str) -> Option<u32> {
    if prefix.is_empty() {
        return Some(2);
    }
    if candidate.starts_with(prefix) {
        return Some(0);
    }
    let lower = candidate.to_lowercase();
    let prefix_lower = prefix.to_lowercase();
    if lower.starts_with(&prefix_lower) {
        return Some(1);
    }
    // camelCase / snake_case boundary match: "sb" matches "StringBuffer".
    let mut boundary = String::new();
    for (i, c) in candidate.char_indices() {
        let prev = candidate[..i].chars().next_back();
        let is_boundary = match prev {
            None => true,
            Some(p) => {
                p == '_'
                    || p == '-'
                    || p == '.'
                    || p == ':'
                    || (p.is_lowercase() && c.is_uppercase())
            }
        };
        if is_boundary && !c.is_ascii_punctuation() {
            boundary.push(c.to_ascii_lowercase());
        }
    }
    if boundary.starts_with(&prefix_lower) {
        return Some(2);
    }
    // Subsequence match, greedy from the left.
    let mut chars = lower.chars();
    let mut last = 0usize;
    let mut gaps = 0u32;
    for want in prefix_lower.chars() {
        let mut found = false;
        for (i, have) in chars.by_ref().enumerate() {
            if have == want {
                gaps += i as u32;
                last = i;
                found = true;
                break;
            }
        }
        if !found {
            return None;
        }
    }
    Some(3 + gaps + last.min(20) as u32)
}

/// Snippets per language id, as `(trigger, label, body)`.
///
/// Bodies use `${n:placeholder}` for fields the user usually renames and
/// `${n|a,b|}` for small enumerations, so accepting a snippet selects the
/// first field instead of dropping the caret at the end.
fn snippets(language: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match language {
        "rust" => &[
            ("fn", "fn — function", "fn ${1:name}(${2}) {\n    $0\n}"),
            (
                "test",
                "test — unit test",
                "#[test]\nfn ${1:name}() {\n    $0\n}",
            ),
            (
                "for",
                "for — loop",
                "for ${1:item} in ${2:items} {\n    $0\n}",
            ),
            ("while", "while — loop", "while ${1:condition} {\n    $0\n}"),
            ("if", "if — condition", "if ${1:condition} {\n    $0\n}"),
            (
                "match",
                "match — arms",
                "match ${1:value} {\n    ${2:_} => $0,\n}",
            ),
            ("impl", "impl — block", "impl ${1:Type} {\n    $0\n}"),
            ("struct", "struct — fields", "struct ${1:Name} {\n    $0\n}"),
            ("enum", "enum — variants", "enum ${1:Name} {\n    $0\n}"),
            (
                "println",
                "println! — line",
                "println!(\"${1}\", ${2:value});",
            ),
            (
                "eprintln",
                "eprintln! — line",
                "eprintln!(\"${1}\", ${2:value});",
            ),
            (
                "format",
                "format! — string",
                "format!(\"${1}\", ${2:value})",
            ),
            (
                "derive",
                "derive — attributes",
                "#[derive(${1:Debug, Clone})]$0",
            ),
            ("vec", "vec! — macro", "vec![${1}]"),
        ],
        "typescript" | "javascript" => &[
            (
                "function",
                "function — block",
                "function ${1:name}(${2}) {\n    $0\n}",
            ),
            ("const", "const — binding", "const ${1:name} = ${2:value};"),
            ("let", "let — binding", "let ${1:name} = ${2:value};"),
            (
                "arrow",
                "arrow — function",
                "const ${1:name} = (${2}) => {\n    $0\n};",
            ),
            ("if", "if — condition", "if (${1:condition}) {\n    $0\n}"),
            (
                "for",
                "for — loop",
                "for (const ${1:item} of ${2:items}) {\n    $0\n}",
            ),
            (
                "import",
                "import — module",
                "import { ${1} } from \"${2:module}\";",
            ),
            ("log", "console.log", "console.log(${1});"),
        ],
        "python" => &[
            ("def", "def — function", "def ${1:name}(${2}):\n    $0"),
            ("class", "class — block", "class ${1:Name}:\n    $0"),
            ("if", "if — condition", "if ${1:condition}:\n    $0"),
            ("for", "for — loop", "for ${1:item} in ${2:items}:\n    $0"),
            ("while", "while — loop", "while ${1:condition}:\n    $0"),
            ("print", "print — call", "print(${1})"),
            (
                "try",
                "try — block",
                "try:\n    $0\nexcept Exception as ${1:error}:\n    raise",
            ),
        ],
        "shell" => &[
            (
                "if",
                "if — block",
                "if [ ${1:condition} ]; then\n    $0\nfi",
            ),
            (
                "for",
                "for — loop",
                "for ${1:item} in ${2:items}; do\n    $0\ndone",
            ),
            ("func", "function — block", "${1:name}() {\n    $0\n}"),
        ],
        "markdown" => &[
            ("h1", "heading — level 1", "# ${1:title}$0"),
            ("h2", "heading — level 2", "## ${1:title}$0"),
            ("link", "link", "[${1:text}](${2:url})$0"),
            ("image", "image", "![${1:alt}](${2:src})$0"),
            ("code", "code fence", "```${1:language}\n$0\n```"),
            (
                "table",
                "table",
                "| ${1:a} | ${2:b} |\n| - | - |\n| $0 |  |",
            ),
            ("todo", "task list", "- [ ] ${1:task}$0"),
        ],
        "json" => &[("\"\"", "key — pair", "\"${1:key}\": $0")],
        _ => &[],
    }
}

/// Declarations found in the document, e.g. `fn parse_line` becomes a function.
fn declarations(text: &str) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let (kind, rest) = if let Some(rest) = trimmed.strip_prefix("pub fn ") {
            (Kind::Function, rest)
        } else if let Some(rest) = trimmed.strip_prefix("fn ") {
            (Kind::Function, rest)
        } else if let Some(rest) = trimmed.strip_prefix("async fn ") {
            (Kind::Function, rest)
        } else if let Some(rest) = trimmed.strip_prefix("def ") {
            (Kind::Function, rest)
        } else if let Some(rest) = trimmed.strip_prefix("function ") {
            (Kind::Function, rest)
        } else if let Some(rest) = trimmed.strip_prefix("pub struct ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("struct ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("pub enum ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("enum ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("trait ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("class ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("interface ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("type ") {
            (Kind::Type, rest)
        } else if let Some(rest) = trimmed.strip_prefix("let ") {
            (Kind::Variable, rest)
        } else if let Some(rest) = trimmed.strip_prefix("const ") {
            (Kind::Constant, rest)
        } else if let Some(rest) = trimmed.strip_prefix("static ") {
            (Kind::Constant, rest)
        } else if let Some(rest) = trimmed.strip_prefix("var ") {
            (Kind::Variable, rest)
        } else if let Some(rest) = trimmed.strip_prefix("mod ") {
            (Kind::Module, rest)
        } else if let Some(rest) = trimmed.strip_prefix("import ") {
            (Kind::Module, rest)
        } else if let Some(rest) = trimmed.strip_prefix("use ") {
            (Kind::Module, rest)
        } else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| is_word_char(*c) || *c == ':')
            .collect();
        let name = name.trim_end_matches(':').to_string();
        if name.is_empty()
            || !name
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            continue;
        }
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        items.push(Item::new(&name, kind).with_detail(kind.label()));
    }
    items
}

/// Every identifier in the document, most frequent first.
fn words(text: &str, limit: usize) -> Vec<Item> {
    let mut counts: Vec<(String, u32)> = Vec::new();
    let mut current = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if is_word_char(c) {
            current.push(c);
            continue;
        }
        if current.len() >= 2
            && current
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
            && !counts.iter().any(|(w, _)| *w == current)
        {
            counts.push((std::mem::take(&mut current), 1));
        } else {
            current.clear();
        }
    }
    counts.sort_by(|a, b| a.0.cmp(&b.0));
    counts
        .into_iter()
        .take(limit)
        .map(|(word, _)| Item::new(&word, Kind::Text).with_detail("text"))
        .collect()
}

/// All suggestions for `text` at `caret`, best first.
pub fn suggest(
    text: &str,
    caret: usize,
    language: &str,
    keywords: &[&str],
    types: &[&str],
    limit: usize,
) -> Vec<Item> {
    let (_, prefix) = prefix_at(text, caret);
    let mut items: Vec<Item> = Vec::new();

    for keyword in keywords {
        items.push(Item::new(keyword, Kind::Keyword));
    }
    for ty in types {
        items.push(Item::new(ty, Kind::Type));
    }
    for (trigger, label, body) in snippets(language) {
        items.push(
            Item::new(label, Kind::Snippet)
                .with_insert(body)
                .with_detail(trigger),
        );
    }
    items.extend(declarations(text));
    items.extend(words(text, 400));

    // Keep the best kind per label: a keyword wins over the same word showing
    // up as a plain identifier.
    let mut unique: Vec<Item> = Vec::with_capacity(items.len());
    for item in items {
        match unique
            .iter_mut()
            .find(|existing| existing.label == item.label)
        {
            Some(existing) => {
                if item.kind.weight() < existing.kind.weight() {
                    let keep_snippet = existing.kind == Kind::Snippet;
                    if !keep_snippet {
                        *existing = item;
                    }
                }
            }
            None => unique.push(item),
        }
    }

    let mut scored: Vec<(u32, u8, usize, Item)> = unique
        .into_iter()
        .filter_map(|item| {
            // Snippet rows are matched on their trigger, not the pretty label.
            let needle = if item.kind == Kind::Snippet {
                item.detail.clone()
            } else {
                item.label.clone()
            };
            let score = score(&needle, &prefix)?;
            let length = item.label.chars().count();
            Some((score, item.kind.weight(), length, item))
        })
        .collect();
    scored.sort_by_key(|a| (a.0, a.1, a.2));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, item)| item)
        .collect()
}

/// What inserting a suggestion did to the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    /// Caret position, in chars, after the insertion.
    pub caret: usize,
    /// Tabstop ranges, in chars, into `text`; empty for plain text.
    pub tabstops: Vec<(usize, usize)>,
}

/// Replace the word ending at `caret` with `item`'s insertion text.
///
/// Returns the new text and where every tabstop landed, both in chars.
pub fn apply(text: &str, caret: usize, item: &Item) -> Applied {
    let (start, _) = prefix_at(text, caret);
    let chars: Vec<char> = text.chars().collect();
    let expansion = item.expansion();
    let before = start;
    let mut out: String = chars[..start].iter().collect();
    out.push_str(&expansion.text);
    out.extend(chars[caret.min(chars.len())..].iter());
    let tabstops: Vec<(usize, usize)> = expansion
        .tabstops
        .iter()
        .map(|stop| (before + stop.start, before + stop.end))
        .collect();
    let first = expansion.first();
    Applied {
        text: out,
        caret: before + first.end,
        tabstops,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_suggest(text: &str, caret: usize) -> Vec<Item> {
        suggest(
            text,
            caret,
            "rust",
            &["fn", "let", "match"],
            &["String", "Vec"],
            50,
        )
    }

    #[test]
    fn prefix_at_finds_the_word_before_the_caret() {
        assert_eq!(prefix_at("let total = 0", 9), (4, "total".to_string()));
        assert_eq!(prefix_at("let total = 0", 3), (0, "let".to_string()));
        assert_eq!(prefix_at("", 0), (0, String::new()));
        // A caret in the middle of a word keeps the whole word in range.
        assert_eq!(prefix_at("value", 2), (0, "va".to_string()));
    }

    #[test]
    fn keywords_and_types_are_offered() {
        let items = rust_suggest("fn main() {\n    ma\n}", 21);
        assert!(items
            .iter()
            .any(|i| i.label == "match" && i.kind == Kind::Keyword));
        assert!(items
            .iter()
            .any(|i| i.label == "String" && i.kind == Kind::Type));
    }

    #[test]
    fn declarations_become_functions_and_types() {
        let text = "fn parse_line(input: &str) -> Line {}\nstruct Line {}\nlet count = 0;\n";
        let items = rust_suggest(text, text.chars().count());
        assert!(items
            .iter()
            .any(|i| i.label == "parse_line" && i.kind == Kind::Function));
        assert!(items
            .iter()
            .any(|i| i.label == "Line" && i.kind == Kind::Type));
        assert!(items
            .iter()
            .any(|i| i.label == "count" && i.kind == Kind::Variable));
    }

    #[test]
    fn prefix_matches_rank_above_subsequences() {
        let items = suggest(
            "ma mo m_a_t_c_h",
            2,
            "rust",
            &["match", "max", "m"],
            &[],
            10,
        );
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        let exact = labels.iter().position(|l| *l == "match").unwrap();
        let fuzzy = labels.iter().position(|l| *l == "m_a_t_c_h").unwrap();
        assert!(exact < fuzzy, "exact prefix must sort first: {labels:?}");
        assert!(labels.iter().position(|l| *l == "max").unwrap() < fuzzy);
    }

    #[test]
    fn empty_prefix_lists_snippets_and_keywords_first() {
        let items = rust_suggest("", 0);
        assert!(items.iter().any(|i| i.kind == Kind::Snippet));
        assert!(items.iter().any(|i| i.kind == Kind::Keyword));
        // Snippets and keywords outrank plain words at equal scores.
        assert_ne!(items[0].kind, Kind::Text);
    }

    #[test]
    fn snippets_carry_a_caret_marker() {
        let items = rust_suggest("f", 1);
        let snippet = items.iter().find(|i| i.kind == Kind::Snippet).unwrap();
        assert!(!snippet.insertion().is_empty());
        assert!(!snippet.tabstops().is_empty());
    }

    #[test]
    fn applying_a_snippet_replaces_the_prefix_and_places_the_caret() {
        let (text, caret) = ("fn main() {\n    for\n}", 19);
        let item =
            Item::new("for — loop", Kind::Snippet).with_insert("for item in items {\n    $0\n}");
        let applied = apply(text, caret, &item);
        let new = applied.text;
        let at = applied.caret;
        assert_eq!(new, "fn main() {\n    for item in items {\n    \n}\n}");
        let chars: Vec<char> = new.chars().collect();
        // Caret lands on the blank body line, not after the whole snippet.
        assert_eq!(chars[at - 1], ' ');
        assert_eq!(chars[at], '\n');
        assert!(new.contains("for item in items"));
        // A plain `$0` snippet has a single target.
        assert_eq!(applied.tabstops.len(), 1);
    }

    #[test]
    fn a_placeholder_becomes_the_first_selection() {
        let item = Item::new("fn", Kind::Snippet).with_insert("fn ${1:name}(${2}) {\n    $0\n}");
        let applied = apply("", 0, &item);
        assert_eq!(applied.text, "fn name() {\n    \n}");
        // Targets: the name, the empty parameter list, then the body.
        assert_eq!(applied.tabstops, vec![(3, 7), (8, 8), (16, 16)]);
        assert_eq!(applied.caret, 7);
    }

    #[test]
    fn a_word_is_not_offered_twice() {
        let text = "fn alpha() {}\nlet alpha = alpha;\n";
        let items = rust_suggest(text, text.chars().count());
        assert_eq!(items.iter().filter(|i| i.label == "alpha").count(), 1);
        // The function declaration wins over the plain word.
        assert_eq!(
            items.iter().find(|i| i.label == "alpha").unwrap().kind,
            Kind::Function
        );
    }

    #[test]
    fn score_prefers_case_sensitive_prefixes() {
        assert_eq!(score("String", "Str"), Some(0));
        assert_eq!(score("String", "str"), Some(1));
        assert_eq!(score("StringBuffer", "sb"), Some(2));
        assert!(score("String", "xyz").is_none());
    }

    #[test]
    fn snippet_insertion_strips_the_marker() {
        let item = Item::new("if", Kind::Snippet).with_insert("if x {\n    $0\n}");
        assert_eq!(item.insertion(), "if x {\n    \n}");
        assert_eq!(item.tabstops()[0].start, "if x {\n    ".chars().count());
    }
}
