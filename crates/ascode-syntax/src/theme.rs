//! Editor themes. Colours are CSS-style `#rrggbb` strings so the same theme
//! drives the desktop renderer and the Android Compose/Canvas surface.

use std::collections::HashMap;

use crate::token::TokenKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenStyle {
    pub color: String,
    pub bold: bool,
    pub italic: bool,
}

impl TokenStyle {
    fn new(color: &str) -> Self {
        TokenStyle {
            color: color.to_string(),
            bold: false,
            italic: false,
        }
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    pub kind: ThemeKind,
    pub background: String,
    pub foreground: String,
    pub selection: String,
    pub line_highlight: String,
    pub gutter: String,
    pub minimap: String,
    pub status_bar: String,
    pub accent: String,
    styles: HashMap<TokenKind, TokenStyle>,
}

impl Theme {
    pub fn dark() -> Self {
        let mut styles = HashMap::new();
        styles.insert(TokenKind::Keyword, TokenStyle::new("#c586c0"));
        styles.insert(TokenKind::Type, TokenStyle::new("#4ec9b0"));
        styles.insert(TokenKind::Function, TokenStyle::new("#dcdcaa"));
        styles.insert(TokenKind::Variable, TokenStyle::new("#9cdcfe"));
        styles.insert(TokenKind::Constant, TokenStyle::new("#4fc1ff"));
        styles.insert(TokenKind::Property, TokenStyle::new("#9cdcfe"));
        styles.insert(TokenKind::String, TokenStyle::new("#ce9178"));
        styles.insert(TokenKind::Number, TokenStyle::new("#b5cea8"));
        styles.insert(TokenKind::Comment, TokenStyle::new("#6a9955").italic());
        styles.insert(TokenKind::Operator, TokenStyle::new("#d4d4d4"));
        styles.insert(TokenKind::Punctuation, TokenStyle::new("#d4d4d4"));
        styles.insert(TokenKind::Tag, TokenStyle::new("#569cd6"));
        styles.insert(TokenKind::Attribute, TokenStyle::new("#9cdcfe"));
        styles.insert(TokenKind::Heading, TokenStyle::new("#569cd6").bold());
        styles.insert(TokenKind::Emphasis, TokenStyle::new("#d7ba7d").italic());
        styles.insert(TokenKind::Link, TokenStyle::new("#3794ff"));
        styles.insert(TokenKind::Invalid, TokenStyle::new("#f44747"));
        Theme {
            name: "AsCode Dark".into(),
            kind: ThemeKind::Dark,
            background: "#1e1e1e".into(),
            foreground: "#d4d4d4".into(),
            selection: "#264f78".into(),
            line_highlight: "#ffffff0a".into(),
            gutter: "#858585".into(),
            minimap: "#1e1e1e".into(),
            status_bar: "#007acc".into(),
            accent: "#0e639c".into(),
            styles,
        }
    }

    pub fn light() -> Self {
        let mut styles = HashMap::new();
        styles.insert(TokenKind::Keyword, TokenStyle::new("#af00db"));
        styles.insert(TokenKind::Type, TokenStyle::new("#267f99"));
        styles.insert(TokenKind::Function, TokenStyle::new("#795e26"));
        styles.insert(TokenKind::Variable, TokenStyle::new("#001080"));
        styles.insert(TokenKind::Constant, TokenStyle::new("#0070c1"));
        styles.insert(TokenKind::Property, TokenStyle::new("#001080"));
        styles.insert(TokenKind::String, TokenStyle::new("#a31515"));
        styles.insert(TokenKind::Number, TokenStyle::new("#098658"));
        styles.insert(TokenKind::Comment, TokenStyle::new("#008000").italic());
        styles.insert(TokenKind::Operator, TokenStyle::new("#000000"));
        styles.insert(TokenKind::Punctuation, TokenStyle::new("#000000"));
        styles.insert(TokenKind::Tag, TokenStyle::new("#800000"));
        styles.insert(TokenKind::Attribute, TokenStyle::new("#e50000"));
        styles.insert(TokenKind::Heading, TokenStyle::new("#800000").bold());
        styles.insert(TokenKind::Emphasis, TokenStyle::new("#795e26").italic());
        styles.insert(TokenKind::Link, TokenStyle::new("#0451a5"));
        styles.insert(TokenKind::Invalid, TokenStyle::new("#cd3131"));
        Theme {
            name: "AsCode Light".into(),
            kind: ThemeKind::Light,
            background: "#ffffff".into(),
            foreground: "#000000".into(),
            selection: "#add6ff".into(),
            line_highlight: "#0000000a".into(),
            gutter: "#237893".into(),
            minimap: "#ffffff".into(),
            status_bar: "#007acc".into(),
            accent: "#007acc".into(),
            styles,
        }
    }

    pub fn style(&self, kind: TokenKind) -> TokenStyle {
        self.styles
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| TokenStyle::new(&self.foreground))
    }

    /// A deep blue variant of the dark theme, for long sessions at night.
    pub fn midnight() -> Self {
        let mut theme = Theme::dark();
        theme.name = "AsCode Midnight".into();
        theme.background = "#0d1117".into();
        theme.foreground = "#c9d1d9".into();
        theme.selection = "#1f3a5f".into();
        theme.line_highlight = "#ffffff08".into();
        theme.gutter = "#6e7681".into();
        theme.minimap = "#0d1117".into();
        theme.status_bar = "#1f6feb".into();
        theme.accent = "#1f6feb".into();
        theme
    }

    /// Maximum-contrast dark, for bright rooms and small screens.
    pub fn high_contrast() -> Self {
        let mut theme = Theme::dark();
        theme.name = "AsCode High Contrast".into();
        theme.background = "#000000".into();
        theme.foreground = "#ffffff".into();
        theme.selection = "#1a4d8f".into();
        theme.line_highlight = "#ffffff14".into();
        theme.gutter = "#b8b8b8".into();
        theme.minimap = "#000000".into();
        theme.status_bar = "#0f4c9c".into();
        theme.accent = "#0f4c9c".into();
        theme
    }

    /// Every theme the picker offers, in menu order.
    pub fn all() -> Vec<Theme> {
        vec![
            Theme::dark(),
            Theme::midnight(),
            Theme::light(),
            Theme::high_contrast(),
        ]
    }

    /// Resolve a named theme, falling back to dark.
    pub fn by_name(name: &str) -> Self {
        match name {
            "light" | "AsCode Light" => Theme::light(),
            "AsCode Midnight" | "midnight" => Theme::midnight(),
            "AsCode High Contrast" | "high-contrast" => Theme::high_contrast(),
            _ => Theme::dark(),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme::dark()
    }
}
