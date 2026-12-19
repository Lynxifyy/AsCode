//! Token model shared by every language implementation.

/// Semantic token classes, mirroring the ones VS Code themes use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    Function,
    Variable,
    Constant,
    Property,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Tag,
    Attribute,
    Heading,
    Emphasis,
    Link,
    Invalid,
}

/// Lexer state carried from one line to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineState {
    pub in_block_comment: bool,
    pub in_string: Option<char>,
    pub in_fence: bool,
    /// Nesting depth for Markdown/HTML constructs that span lines.
    pub depth: u16,
    /// Lua long-bracket level (0 = none) for `[[ ... ]]` and `[==[ ... ]==]`.
    pub long_level: u16,
    /// Whether `long_level` belongs to a `--[[ ... ]]` comment, not a string.
    pub long_comment: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
    /// Byte offset of the token within its line.
    pub start: u32,
}

impl Token {
    pub fn new(kind: TokenKind, text: impl Into<String>, start: usize) -> Self {
        Token {
            kind,
            text: text.into(),
            start: start as u32,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenizedLine {
    pub tokens: Vec<Token>,
}

impl TokenizedLine {
    pub fn text(&self) -> String {
        self.tokens.iter().map(|t| t.text.as_str()).collect()
    }

    pub fn tokens_of(&self, kind: TokenKind) -> impl Iterator<Item = &Token> {
        self.tokens.iter().filter(move |t| t.kind == kind)
    }
}
