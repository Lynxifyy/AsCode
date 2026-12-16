//! Guess the language of a document when its name does not say it.
//!
//! Extension mapping is exact, so it always wins. Untitled buffers, extension
//! less scripts (`bin/deploy`, `configure`) and pasted text have no useful
//! name, so they are scored on their content instead.

use crate::languages::language_id_for_path;
use crate::LanguageId;

/// How a language was chosen, for the "why" line under the switch toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The file name mapped to a language.
    Extension,
    /// The content carried a signature (`#!/bin/bash`, `<?xml`, `package main`).
    Signature(&'static str),
    /// Content scored highest, but nothing matched exactly.
    Heuristic,
    /// Nothing matched.
    Nothing,
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub id: LanguageId,
    pub confidence: u8,
    pub source: Source,
}

impl Detection {
    pub fn is_confident(&self) -> bool {
        self.confidence >= 70
    }

    /// The sentence shown when the language changed under the user's feet.
    pub fn explain(&self) -> String {
        match self.source {
            Source::Extension => "from the file extension".to_string(),
            Source::Signature(signature) => format!("from `{signature}`"),
            Source::Heuristic => "from the content".to_string(),
            Source::Nothing => "no language could be guessed".to_string(),
        }
    }
}

/// Work out the language for a path (if any) and the text in the buffer.
///
/// A file whose extension already names a language is never second-guessed:
/// a `.html` file full of inline `<script>` is still HTML.
pub fn detect(path: Option<&str>, text: &str) -> Detection {
    if let Some(path) = path {
        let id = language_id_for_path(path);
        if id != LanguageId::PlainText {
            return Detection {
                id,
                confidence: 100,
                source: Source::Extension,
            };
        }
    }
    detect_content(text)
}

/// Signature-based detection first, then a score across every candidate.
pub fn detect_content(text: &str) -> Detection {
    let head: String = text.chars().take(4000).collect();
    if head.trim().is_empty() {
        return Detection {
            id: LanguageId::PlainText,
            confidence: 0,
            source: Source::Nothing,
        };
    }

    if let Some(detection) = signature(&head) {
        return detection;
    }

    let mut best = (LanguageId::PlainText, 0u32);
    for candidate in candidates() {
        let score = (candidate.score)(&head);
        if score > best.1 {
            best = (candidate.id, score);
        }
    }
    if best.1 < 3 {
        return Detection {
            id: LanguageId::PlainText,
            confidence: 0,
            source: Source::Nothing,
        };
    }
    Detection {
        id: best.0,
        confidence: (40 + best.1.min(9) * 6) as u8,
        source: Source::Heuristic,
    }
}

fn signature(text: &str) -> Option<Detection> {
    let first = text.lines().find(|line| !line.trim().is_empty())?;
    let trimmed = first.trim();
    if let Some(rest) = trimmed.strip_prefix("#!") {
        let (id, label) = if rest.contains("python") {
            (LanguageId::Python, "#!/usr/bin/env python")
        } else if rest.contains("node") {
            (LanguageId::JavaScript, "#!/usr/bin/env node")
        } else if rest.contains("bash") {
            (LanguageId::Shell, "#!/bin/bash")
        } else if rest.contains("zsh") {
            (LanguageId::Shell, "#!/bin/zsh")
        } else {
            (LanguageId::Shell, "#!")
        };
        return Some(Detection {
            id,
            confidence: 95,
            source: Source::Signature(label),
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    let xml = Detection {
        id: LanguageId::Xml,
        confidence: 92,
        source: Source::Signature("<?xml"),
    };
    if lower.starts_with("<?xml") {
        return Some(xml);
    }
    if lower.starts_with("<!doctype html") {
        return Some(Detection {
            id: LanguageId::Html,
            confidence: 96,
            source: Source::Signature("<!doctype html>"),
        });
    }
    if lower.starts_with("<svg") {
        return Some(Detection {
            id: LanguageId::Xml,
            confidence: 90,
            source: Source::Signature("<svg"),
        });
    }
    if lower.starts_with("<html") {
        return Some(Detection {
            id: LanguageId::Html,
            confidence: 90,
            source: Source::Signature("<html"),
        });
    }
    let go = Detection {
        id: LanguageId::Go,
        confidence: 90,
        source: Source::Signature("package "),
    };
    if lower.starts_with("package ")
        && (text.contains("func ") || lower.starts_with("package main"))
    {
        return Some(go);
    }
    None
}

struct Candidate {
    id: LanguageId,
    score: fn(&str) -> u32,
}

fn candidates() -> Vec<Candidate> {
    vec![
        Candidate {
            id: LanguageId::Json,
            score: score_json,
        },
        Candidate {
            id: LanguageId::Html,
            score: score_html,
        },
        Candidate {
            id: LanguageId::Xml,
            score: score_xml,
        },
        Candidate {
            id: LanguageId::Yaml,
            score: score_yaml,
        },
        Candidate {
            id: LanguageId::Toml,
            score: score_toml,
        },
        Candidate {
            id: LanguageId::Rust,
            score: score_rust,
        },
        Candidate {
            id: LanguageId::Cpp,
            score: score_cpp,
        },
        Candidate {
            id: LanguageId::C,
            score: score_c,
        },
        Candidate {
            id: LanguageId::Go,
            score: score_go,
        },
        Candidate {
            id: LanguageId::Java,
            score: score_java,
        },
        Candidate {
            id: LanguageId::Python,
            score: score_python,
        },
        Candidate {
            id: LanguageId::TypeScript,
            score: score_typescript,
        },
        Candidate {
            id: LanguageId::JavaScript,
            score: score_js,
        },
        Candidate {
            id: LanguageId::Shell,
            score: score_shell,
        },
        Candidate {
            id: LanguageId::Sql,
            score: score_sql,
        },
        Candidate {
            id: LanguageId::Css,
            score: score_css,
        },
        Candidate {
            id: LanguageId::Markdown,
            score: score_markdown,
        },
    ]
}

fn count_lines(text: &str, predicate: impl Fn(&str) -> bool) -> u32 {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| predicate(line))
        .count() as u32
}

fn score_json(text: &str) -> u32 {
    let trimmed = text.trim();
    let balanced = trimmed.starts_with('{') && trimmed.ends_with('}')
        || trimmed.starts_with('[') && trimmed.ends_with(']');
    if !balanced {
        return 0;
    }
    let mut score = 2;
    if text.contains("\":") || text.contains("\": ") {
        score += 3;
    }
    if text.contains("null") || text.contains("true") || text.contains("false") {
        score += 1;
    }
    if text.contains("</") {
        score = 0;
    }
    score
}

fn score_html(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("<!DOCTYPE") || text.contains("<!doctype") {
        score += 4;
    }
    let tags = [
        "<div", "<span", "<p>", "<script", "<style", "<body", "<head", "<a href", "</div>", "</p>",
    ];
    score + tags.iter().filter(|tag| text.contains(*tag)).count() as u32 * 2
}

fn score_xml(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("<?xml") {
        score += 4;
    }
    if text.contains("<rss") || text.contains("<feed") || text.contains("<project") {
        score += 2;
    }
    if text.contains("</") && !text.contains("<div") && !text.contains("<html") {
        score += 1;
    }
    score
}

fn score_yaml(text: &str) -> u32 {
    if text.contains('{') && text.contains("\":") {
        return 0;
    }
    let mut score = 0;
    if text.starts_with("---") {
        score += 4;
    }
    let pairs = count_lines(text, |line| {
        !line.starts_with('#')
            && !line.starts_with('-')
            && line
                .split_once(':')
                .is_some_and(|(key, _)| !key.is_empty() && !key.contains(' ') && !key.contains('"'))
    });
    score += pairs.min(5);
    if text.lines().any(|line| line.trim_start().starts_with("- ")) {
        score += 1;
    }
    if text.contains(';') && text.contains('{') {
        score = 0;
    }
    score
}

fn score_toml(text: &str) -> u32 {
    let mut score = 0;
    if count_lines(text, |line| line.starts_with('[') && line.ends_with(']')) > 0 {
        score += 3;
    }
    let assignments = count_lines(text, |line| {
        line.split_once('=').is_some_and(|(key, value)| {
            !key.contains(' ') && !key.contains(':') && !value.trim().starts_with('{')
        })
    });
    score += assignments.min(4);
    if text.contains("function") || text.contains("=>") {
        score = 0;
    }
    score
}

fn score_rust(text: &str) -> u32 {
    let signals = [
        "fn main(",
        "use std::",
        "let mut ",
        "impl ",
        "pub struct",
        "pub fn",
        "#[derive(",
        "#[test]",
        "println!",
        "match ",
        "-> Result<",
        "&self",
    ];
    signals.iter().filter(|s| text.contains(*s)).count() as u32 * 2
}

fn score_cpp(text: &str) -> u32 {
    let signals = [
        "std::",
        "namespace ",
        "template<",
        "class ",
        "public:",
        "private:",
        "#include <iostream>",
        "#include <vector>",
        "cout <<",
        "nullptr",
    ];
    let score = signals.iter().filter(|s| text.contains(*s)).count() as u32 * 2;
    // `class X {` is also valid C++, but a file with `::` and templates is not C.
    if text.contains("std::") || text.contains("template<") {
        score + 1
    } else {
        score
    }
}

fn score_c(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("#include <stdio.h>") || text.contains("#include <stdlib.h>") {
        score += 4;
    }
    if text.contains("printf(") || text.contains("malloc(") {
        score += 2;
    }
    if text.contains("int main(") {
        score += 2;
    }
    if count_lines(text, |line| line.starts_with("#include")) > 0 {
        score += 1;
    }
    if text.contains("std::") || text.contains("class ") {
        score = 0;
    }
    score
}

fn score_go(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("package main") || text.contains("package ") && text.contains("func ") {
        score += 4;
    }
    if text.contains("func ") && text.contains(") error") {
        score += 2;
    }
    if text.contains(":= ") {
        score += 2;
    }
    if text.contains("fmt.") {
        score += 2;
    }
    score
}

fn score_java(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("public class ") || text.contains("public final class ") {
        score += 3;
    }
    if text.contains("import java.") {
        score += 4;
    }
    if text.contains("System.out.println") {
        score += 2;
    }
    if text.contains("@Override") {
        score += 1;
    }
    if text.contains("fn ") || text.contains("std::") {
        score = 0;
    }
    score
}

fn score_python(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("if __name__ ==") {
        score += 4;
    }
    let defs = count_lines(text, |line| {
        line.starts_with("def ") && line.ends_with(':')
            || line.starts_with("class ") && line.ends_with(':')
    });
    score += defs.min(4) * 2;
    if text.contains("import ") || text.contains("from ") && text.contains(" import ") {
        score += 1;
    }
    if text.contains("self.") || text.contains("elif ") {
        score += 2;
    }
    if text.contains("None:") || text.contains(": None") || text.contains("\"\"\"") {
        score += 1;
    }
    if text.contains(';') && text.contains('}') {
        score = 0;
    }
    score
}

fn score_typescript(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("interface ") && text.contains('{') {
        score += 3;
    }
    if text.contains(": string") || text.contains(": number") || text.contains(": boolean") {
        score += 3;
    }
    if text.contains("type ") && text.contains(" = ") {
        score += 2;
    }
    if text.contains("export const") || text.contains("import type") {
        score += 2;
    }
    if text.contains("<T>") || text.contains("<T,") {
        score += 1;
    }
    score
}

fn score_js(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("function ") || text.contains("=> {") {
        score += 2;
    }
    if text.contains("require(") || text.contains("module.exports") {
        score += 3;
    }
    if text.contains("console.log") {
        score += 2;
    }
    if text.contains("document.") || text.contains("window.") {
        score += 1;
    }
    if text.contains("let ") || text.contains("const ") {
        score += 1;
    }
    if text.contains("fn ") || text.contains("def ") {
        score = 0;
    }
    score
}

fn score_shell(text: &str) -> u32 {
    let mut score = 0;
    if text.contains("#!/bin/") {
        score += 4;
    }
    if text.contains("if [") || text.contains("if [[") {
        score += 2;
    }
    if text.contains("then") && text.contains("fi") {
        score += 2;
    }
    if text.contains("echo ") || text.contains("export ") {
        score += 1;
    }
    if text.contains("$(") || text.contains("${") {
        score += 1;
    }
    score
}

fn score_sql(text: &str) -> u32 {
    let upper = text.to_ascii_uppercase();
    let mut score = 0;
    for keyword in [
        "SELECT ",
        "INSERT INTO",
        "UPDATE ",
        "DELETE FROM",
        "CREATE TABLE",
    ] {
        if upper.contains(keyword) {
            score += 2;
        }
    }
    if upper.contains(" FROM ") && upper.contains(" WHERE ") {
        score += 2;
    }
    if upper.contains(" ORDER BY") || upper.contains(" GROUP BY") {
        score += 1;
    }
    score
}

fn score_css(text: &str) -> u32 {
    let mut score = 0;
    let selectors = count_lines(text, |line| {
        (line.ends_with('{') || line.contains('{'))
            && !line.contains("function")
            && !line.contains("=>")
            && (line.starts_with('.')
                || line.starts_with('#')
                || line.contains(" {")
                || line.contains('{'))
    });
    score += selectors.min(3) * 2;
    if text.contains("color:") || text.contains("margin:") || text.contains("padding:") {
        score += 2;
    }
    if text.contains(":root") || text.contains("@media") {
        score += 2;
    }
    if text.contains("fn ") || text.contains("def ") || text.contains("import ") {
        score = 0;
    }
    score
}

fn score_markdown(text: &str) -> u32 {
    let mut score = 0;
    if count_lines(text, |line| line.starts_with("# ")) > 0 {
        score += 2;
    }
    if text.contains("```") {
        score += 3;
    }
    if text.contains("](") || text.contains("**") {
        score += 1;
    }
    if count_lines(text, |line| {
        line.starts_with("- ") || line.starts_with("* ")
    }) > 1
    {
        score += 1;
    }
    if text.contains("fn ") || text.contains("def ") || text.contains(';') {
        score = 0;
    }
    score
}
