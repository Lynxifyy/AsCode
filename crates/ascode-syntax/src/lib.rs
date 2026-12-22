//! Syntax engine for AsCode.
//!
//! The engine is a hand-written, dependency-free incremental lexer. Each
//! language is described by a [`Language`] implementation that turns one line
//! plus the carried [`LineState`] into tokens and the state for the next line.
//! That keeps highlighting O(visible lines) for edits and lets desktop and
//! Android share one implementation.

mod emmet;
mod languages;
mod theme;
mod token;

pub use emmet::expand;
pub use languages::{
    all_language_ids, language_for_id, language_for_path, language_id_for_path, make_language,
    LanguageId,
};
pub use theme::{Theme, ThemeKind, TokenStyle};
pub use token::{LineState, Token, TokenKind, TokenizedLine};

/// The language for a name such as `rust` or `typescript`.
pub fn language_for_id_str(name: &str) -> Option<Box<dyn Language>> {
    LanguageId::from_name(name).map(make_language)
}

/// A language that can highlight one line at a time.
pub trait Language: Send + Sync {
    fn id(&self) -> LanguageId;
    fn line_comment(&self) -> &'static str;
    /// Words the language treats as keywords. Completion, hover and the
    /// problems panel read this, so it has to match the lexer's own list.
    fn keywords(&self) -> &'static [&'static str] {
        &[]
    }
    /// Built-in type names for the same purposes.
    fn types(&self) -> &'static [&'static str] {
        &[]
    }
    fn block_comment(&self) -> Option<(&'static str, &'static str)>;
    /// Tokenize `line` starting from `state`, returning the next state.
    fn tokenize(&self, line: &str, state: LineState) -> (Vec<Token>, LineState);
}

/// A highlighter bound to a language. It keeps a per-line state cache so an
/// edit only re-lexes the changed line and the lines below it.
pub struct Highlighter {
    language: Box<dyn Language>,
    states: Vec<LineState>,
}

impl Highlighter {
    pub fn new(language: Box<dyn Language>) -> Self {
        Highlighter {
            language,
            states: vec![LineState::default()],
        }
    }

    pub fn for_path(path: &str) -> Self {
        Highlighter::new(language_for_path(path))
    }

    pub fn language_id(&self) -> LanguageId {
        self.language.id()
    }

    pub fn line_comment(&self) -> &'static str {
        self.language.line_comment()
    }

    pub fn keywords(&self) -> &'static [&'static str] {
        self.language.keywords()
    }

    pub fn types(&self) -> &'static [&'static str] {
        self.language.types()
    }

    /// Re-lex `lines`, reusing cached states for lines above `dirty_from`.
    pub fn tokenize_all(&mut self, lines: &[String], dirty_from: usize) -> Vec<TokenizedLine> {
        let from = dirty_from.min(lines.len());
        self.states.truncate(from.max(1));
        let mut out = Vec::with_capacity(lines.len());
        let mut state = *self.states.last().unwrap_or(&LineState::default());
        for (i, line) in lines.iter().enumerate() {
            if i < from {
                let (tokens, next) = self.language.tokenize(line, state);
                out.push(TokenizedLine { tokens });
                state = next;
                continue;
            }
            let (tokens, next) = self.language.tokenize(line, state);
            state = next;
            if self.states.len() <= i + 1 {
                self.states.push(next);
            } else {
                self.states[i + 1] = next;
            }
            out.push(TokenizedLine { tokens });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_highlights_keywords_and_strings() {
        let mut h = Highlighter::for_path("src/main.rs");
        let lines = vec!["fn main() {".to_string(), "    let s = \"hi\";".to_string()];
        let out = h.tokenize_all(&lines, 0);
        assert!(out[0]
            .tokens
            .iter()
            .any(|t| t.kind == TokenKind::Keyword && t.text == "fn"));
        assert!(out[1].tokens.iter().any(|t| t.kind == TokenKind::String));
    }

    #[test]
    fn block_comment_state_carries_across_lines() {
        let mut h = Highlighter::for_path("a.rs");
        let lines = vec![
            "/* start".to_string(),
            "still".to_string(),
            "end */ fn x() {}".to_string(),
        ];
        let out = h.tokenize_all(&lines, 0);
        assert_eq!(out[1].tokens[0].kind, TokenKind::Comment);
        assert!(out[2].tokens.iter().any(|t| t.kind == TokenKind::Keyword));
    }

    #[test]
    fn json_and_markdown_have_languages() {
        assert_eq!(
            Highlighter::for_path("package.json").language_id(),
            LanguageId::Json
        );
        assert_eq!(
            Highlighter::for_path("README.md").language_id(),
            LanguageId::Markdown
        );
        assert_eq!(
            Highlighter::for_path("notes.txt").language_id(),
            LanguageId::PlainText
        );
    }

    #[test]
    fn theme_maps_token_kinds() {
        let theme = Theme::dark();
        assert!(theme.style(TokenKind::Keyword).color.starts_with('#'));
    }
}

mod detect;

pub use detect::{detect, detect_content, Detection, Source as DetectionSource};
