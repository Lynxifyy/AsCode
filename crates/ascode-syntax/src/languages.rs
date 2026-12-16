//! Built-in language definitions and the shared line lexer.

use crate::token::{LineState, Token, TokenKind};
use crate::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    Rust,
    TypeScript,
    JavaScript,
    Json,
    Toml,
    Python,
    Markdown,
    Html,
    Css,
    Shell,
    C,
    Cpp,
    Go,
    Java,
    Yaml,
    Xml,
    Sql,
    PlainText,
}

impl LanguageId {
    pub fn as_str(self) -> &'static str {
        match self {
            LanguageId::Rust => "rust",
            LanguageId::TypeScript => "typescript",
            LanguageId::JavaScript => "javascript",
            LanguageId::Json => "json",
            LanguageId::Toml => "toml",
            LanguageId::Python => "python",
            LanguageId::Markdown => "markdown",
            LanguageId::Html => "html",
            LanguageId::Css => "css",
            LanguageId::Shell => "shell",
            LanguageId::C => "c",
            LanguageId::Cpp => "cpp",
            LanguageId::Go => "go",
            LanguageId::Java => "java",
            LanguageId::Yaml => "yaml",
            LanguageId::Xml => "xml",
            LanguageId::Sql => "sql",
            LanguageId::PlainText => "plaintext",
        }
    }

    /// The name shown in the status bar and the language picker.
    pub fn display(self) -> &'static str {
        match self {
            LanguageId::Rust => "Rust",
            LanguageId::TypeScript => "TypeScript",
            LanguageId::JavaScript => "JavaScript",
            LanguageId::Json => "JSON",
            LanguageId::Toml => "TOML",
            LanguageId::Python => "Python",
            LanguageId::Markdown => "Markdown",
            LanguageId::Html => "HTML",
            LanguageId::Css => "CSS",
            LanguageId::Shell => "Shell Script",
            LanguageId::C => "C",
            LanguageId::Cpp => "C++",
            LanguageId::Go => "Go",
            LanguageId::Java => "Java",
            LanguageId::Yaml => "YAML",
            LanguageId::Xml => "XML",
            LanguageId::Sql => "SQL",
            LanguageId::PlainText => "Plain Text",
        }
    }

    pub fn from_name(name: &str) -> Option<LanguageId> {
        Some(match name.to_ascii_lowercase().as_str() {
            "rust" | "rs" => LanguageId::Rust,
            "typescript" | "ts" | "tsx" => LanguageId::TypeScript,
            "javascript" | "js" | "jsx" => LanguageId::JavaScript,
            "json" | "jsonc" => LanguageId::Json,
            "toml" => LanguageId::Toml,
            "python" | "py" => LanguageId::Python,
            "markdown" | "md" => LanguageId::Markdown,
            "html" => LanguageId::Html,
            "css" | "scss" | "less" => LanguageId::Css,
            "shell" | "bash" | "sh" => LanguageId::Shell,
            "c" => LanguageId::C,
            "cpp" | "c++" | "cxx" | "cc" => LanguageId::Cpp,
            "go" | "golang" => LanguageId::Go,
            "java" => LanguageId::Java,
            "yaml" | "yml" => LanguageId::Yaml,
            "xml" => LanguageId::Xml,
            "sql" => LanguageId::Sql,
            "plaintext" | "text" => LanguageId::PlainText,
            _ => return None,
        })
    }
}

/// Every language the picker can choose, in menu order.
pub fn all_language_ids() -> Vec<LanguageId> {
    vec![
        LanguageId::Rust,
        LanguageId::TypeScript,
        LanguageId::JavaScript,
        LanguageId::Json,
        LanguageId::Toml,
        LanguageId::Python,
        LanguageId::Markdown,
        LanguageId::Html,
        LanguageId::Css,
        LanguageId::Shell,
        LanguageId::C,
        LanguageId::Cpp,
        LanguageId::Go,
        LanguageId::Java,
        LanguageId::Yaml,
        LanguageId::Xml,
        LanguageId::Sql,
        LanguageId::PlainText,
    ]
}

/// The language a file name maps to, without building a lexer.
pub fn language_id_for_path(path: &str) -> LanguageId {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => LanguageId::Rust,
        "ts" | "tsx" | "mts" | "cts" => LanguageId::TypeScript,
        "js" | "jsx" | "mjs" | "cjs" => LanguageId::JavaScript,
        "json" | "jsonc" | "code-workspace" => LanguageId::Json,
        "toml" => LanguageId::Toml,
        "py" | "pyi" => LanguageId::Python,
        "md" | "markdown" => LanguageId::Markdown,
        "html" | "htm" | "vue" | "svelte" => LanguageId::Html,
        "css" | "scss" | "less" => LanguageId::Css,
        "sh" | "bash" | "zsh" | "fish" => LanguageId::Shell,
        "c" | "h" => LanguageId::C,
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ino" => LanguageId::Cpp,
        "go" => LanguageId::Go,
        "java" => LanguageId::Java,
        "yml" | "yaml" => LanguageId::Yaml,
        "xml" | "svg" | "plist" | "xsd" | "xsl" => LanguageId::Xml,
        "sql" => LanguageId::Sql,
        _ => match name {
            "Dockerfile" | "Makefile" | "CMakeLists.txt" => LanguageId::Shell,
            "Cargo.lock" => LanguageId::Toml,
            _ => LanguageId::PlainText,
        },
    }
}

pub fn language_for_path(path: &str) -> Box<dyn Language> {
    language_for_id(language_id_for_path(path))
}

pub fn language_for_id(id: LanguageId) -> Box<dyn Language> {
    match id {
        LanguageId::Markdown => Box::new(MarkdownLanguage),
        LanguageId::Json => Box::new(JsonHighlighter(SyntaxLanguage::json())),
        LanguageId::PlainText => Box::new(PlainLanguage),
        other => Box::new(SyntaxLanguage::for_id(other)),
    }
}

struct SyntaxSpec {
    id: LanguageId,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    line_comment: &'static str,
    block_comment: Option<(&'static str, &'static str)>,
    attributes: bool,
    decorators: bool,
    single_quotes: bool,
    backticks: bool,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while", "yield", "union",
];
const RUST_TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str", "String", "Vec", "Option", "Result", "Box", "Rc", "Arc",
    "HashMap", "HashSet", "Cow", "Path", "PathBuf", "Self",
];
const TS_KEYWORDS: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];
const TS_TYPES: &[&str] = &[
    "any", "boolean", "never", "number", "object", "string", "symbol", "unknown", "Array",
    "Promise", "Map", "Set", "Date", "RegExp", "Error",
];
const PY_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield", "match", "case",
];
const PY_TYPES: &[&str] = &[
    "int", "float", "str", "bool", "bytes", "list", "dict", "set", "tuple", "object",
];
const TOML_KEYWORDS: &[&str] = &["true", "false", "inf", "nan"];
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case",
    "esac", "function", "return", "local", "export", "readonly", "declare", "set", "unset",
    "shift", "trap",
];

const C_KEYWORDS: &[&str] = &[
    "auto",
    "break",
    "case",
    "const",
    "continue",
    "default",
    "do",
    "else",
    "enum",
    "extern",
    "for",
    "goto",
    "if",
    "inline",
    "register",
    "restrict",
    "return",
    "sizeof",
    "static",
    "struct",
    "switch",
    "typedef",
    "union",
    "volatile",
    "while",
    "NULL",
    "true",
    "false",
    "class",
    "namespace",
    "template",
    "typename",
    "public",
    "private",
    "protected",
    "virtual",
    "override",
    "new",
    "delete",
    "using",
    "constexpr",
    "noexcept",
    "nullptr",
    "this",
    "operator",
    "friend",
    "explicit",
    "mutable",
    "static_cast",
    "dynamic_cast",
    "reinterpret_cast",
    "const_cast",
];
const C_TYPES: &[&str] = &[
    "void",
    "char",
    "short",
    "int",
    "long",
    "float",
    "double",
    "signed",
    "unsigned",
    "bool",
    "size_t",
    "ssize_t",
    "uint8_t",
    "uint16_t",
    "uint32_t",
    "uint64_t",
    "int8_t",
    "int16_t",
    "int32_t",
    "int64_t",
    "wchar_t",
    "auto",
    "std",
    "string",
    "vector",
    "map",
    "unique_ptr",
    "shared_ptr",
];
const GO_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
    "nil",
    "true",
    "false",
    "iota",
];
const GO_TYPES: &[&str] = &[
    "bool",
    "byte",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "any",
];
const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "interface",
    "native",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "try",
    "volatile",
    "while",
    "record",
    "sealed",
    "yield",
    "var",
    "true",
    "false",
    "null",
];
const JAVA_TYPES: &[&str] = &[
    "boolean", "byte", "char", "double", "float", "int", "long", "short", "void", "String",
    "Object", "Integer", "Long", "Double", "Float", "Boolean", "List", "Map", "Set", "Optional",
];
const YAML_KEYWORDS: &[&str] = &["true", "false", "null", "yes", "no", "on", "off", "~"];
const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "alter",
    "drop",
    "index",
    "view",
    "join",
    "inner",
    "left",
    "right",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "all",
    "distinct",
    "as",
    "and",
    "or",
    "not",
    "null",
    "is",
    "in",
    "between",
    "like",
    "exists",
    "case",
    "when",
    "then",
    "else",
    "end",
    "primary",
    "key",
    "foreign",
    "references",
    "default",
    "unique",
    "constraint",
    "begin",
    "commit",
    "rollback",
    "with",
    "returning",
];

impl SyntaxSpec {
    fn for_id(id: LanguageId) -> Self {
        match id {
            LanguageId::Rust => SyntaxSpec {
                id,
                keywords: RUST_KEYWORDS,
                types: RUST_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: true,
                decorators: false,
                single_quotes: false,
                backticks: false,
            },
            LanguageId::TypeScript | LanguageId::JavaScript => SyntaxSpec {
                id,
                keywords: TS_KEYWORDS,
                types: TS_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: true,
                single_quotes: true,
                backticks: true,
            },
            LanguageId::Python => SyntaxSpec {
                id,
                keywords: PY_KEYWORDS,
                types: PY_TYPES,
                line_comment: "#",
                block_comment: None,
                attributes: false,
                decorators: true,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Toml => SyntaxSpec {
                id,
                keywords: TOML_KEYWORDS,
                types: &[],
                line_comment: "#",
                block_comment: None,
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Shell => SyntaxSpec {
                id,
                keywords: SHELL_KEYWORDS,
                types: &[],
                line_comment: "#",
                block_comment: None,
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: true,
            },
            LanguageId::Html => SyntaxSpec {
                id,
                keywords: &[],
                types: &[],
                line_comment: "",
                block_comment: Some(("<!--", "-->")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Css => SyntaxSpec {
                id,
                keywords: &[],
                types: &[],
                line_comment: "",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::C => SyntaxSpec {
                id,
                keywords: C_KEYWORDS,
                types: C_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Cpp => SyntaxSpec {
                id,
                keywords: C_KEYWORDS,
                types: C_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Go => SyntaxSpec {
                id,
                keywords: GO_KEYWORDS,
                types: GO_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: false,
                single_quotes: false,
                backticks: true,
            },
            LanguageId::Java => SyntaxSpec {
                id,
                keywords: JAVA_KEYWORDS,
                types: JAVA_TYPES,
                line_comment: "//",
                block_comment: Some(("/*", "*/")),
                attributes: true,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Yaml => SyntaxSpec {
                id,
                keywords: YAML_KEYWORDS,
                types: &[],
                line_comment: "#",
                block_comment: None,
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Xml => SyntaxSpec {
                id,
                keywords: &[],
                types: &[],
                line_comment: "",
                block_comment: Some(("<!--", "-->")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            LanguageId::Sql => SyntaxSpec {
                id,
                keywords: SQL_KEYWORDS,
                types: &[],
                line_comment: "--",
                block_comment: Some(("/*", "*/")),
                attributes: false,
                decorators: false,
                single_quotes: true,
                backticks: false,
            },
            _ => SyntaxSpec {
                id: LanguageId::PlainText,
                keywords: &[],
                types: &[],
                line_comment: "",
                block_comment: None,
                attributes: false,
                decorators: false,
                single_quotes: false,
                backticks: false,
            },
        }
    }

    fn json() -> Self {
        SyntaxSpec {
            id: LanguageId::Json,
            keywords: &["true", "false", "null"],
            types: &[],
            line_comment: "",
            block_comment: None,
            attributes: false,
            decorators: false,
            single_quotes: false,
            backticks: false,
        }
    }

    fn is_keyword(&self, word: &str) -> bool {
        self.keywords.contains(&word)
    }

    fn is_type(&self, word: &str) -> bool {
        self.types.contains(&word)
    }
}

pub struct SyntaxLanguage {
    spec: SyntaxSpec,
}

impl SyntaxLanguage {
    pub fn for_id(id: LanguageId) -> Self {
        SyntaxLanguage {
            spec: SyntaxSpec::for_id(id),
        }
    }

    fn json() -> Self {
        SyntaxLanguage {
            spec: SyntaxSpec::json(),
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl Language for SyntaxLanguage {
    fn id(&self) -> LanguageId {
        self.spec.id
    }

    fn keywords(&self) -> &'static [&'static str] {
        self.spec.keywords
    }

    fn types(&self) -> &'static [&'static str] {
        self.spec.types
    }

    fn line_comment(&self) -> &'static str {
        self.spec.line_comment
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        self.spec.block_comment
    }

    fn tokenize(&self, line: &str, mut state: LineState) -> (Vec<Token>, LineState) {
        let mut tokens = Vec::new();
        let bytes = line.as_bytes();
        let mut i = 0usize;

        // Finish a block comment opened on an earlier line.
        if state.in_block_comment {
            if let Some((_, end)) = self.spec.block_comment {
                match line.find(end) {
                    Some(pos) => {
                        let stop = pos + end.len();
                        tokens.push(Token::new(TokenKind::Comment, &line[..stop], 0));
                        state.in_block_comment = false;
                        i = stop;
                    }
                    None => {
                        tokens.push(Token::new(TokenKind::Comment, line, 0));
                        return (tokens, state);
                    }
                }
            } else {
                state.in_block_comment = false;
            }
        }

        // Finish a multi-line string opened on an earlier line.
        if let Some(quote) = state.in_string {
            match line.find(quote) {
                Some(pos) => {
                    let stop = pos + quote.len_utf8();
                    tokens.push(Token::new(TokenKind::String, &line[..stop], 0));
                    state.in_string = None;
                    i = stop;
                }
                None => {
                    tokens.push(Token::new(TokenKind::String, line, 0));
                    return (tokens, state);
                }
            }
        }

        while i < bytes.len() {
            let rest = &line[i..];
            let c = rest.chars().next().unwrap();

            if c.is_whitespace() {
                let start = i;
                while i < bytes.len() && (bytes[i] as char).is_whitespace() {
                    i += 1;
                }
                tokens.push(Token::new(TokenKind::Plain, &line[start..i], start));
                continue;
            }

            if !self.spec.line_comment.is_empty() && rest.starts_with(self.spec.line_comment) {
                tokens.push(Token::new(TokenKind::Comment, &line[i..], i));
                return (tokens, state);
            }

            if let Some((open, close)) = self.spec.block_comment {
                if let Some(after_open) = rest.strip_prefix(open) {
                    match after_open.find(close) {
                        Some(pos) => {
                            let stop = i + open.len() + pos + close.len();
                            tokens.push(Token::new(TokenKind::Comment, &line[i..stop], i));
                            i = stop;
                        }
                        None => {
                            tokens.push(Token::new(TokenKind::Comment, &line[i..], i));
                            state.in_block_comment = true;
                            return (tokens, state);
                        }
                    }
                    continue;
                }
            }

            if self.spec.attributes && rest.starts_with("#[") {
                match rest.find(']') {
                    Some(pos) => {
                        let stop = i + pos + 1;
                        tokens.push(Token::new(TokenKind::Attribute, &line[i..stop], i));
                        i = stop;
                    }
                    None => {
                        tokens.push(Token::new(TokenKind::Attribute, &line[i..], i));
                        i = bytes.len();
                    }
                }
                continue;
            }

            if self.spec.decorators && c == '@' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i] as char).is_ascii_alphanumeric() {
                    i += 1;
                }
                tokens.push(Token::new(TokenKind::Attribute, &line[start..i], start));
                continue;
            }

            let quoted = c == '"'
                || (c == '\'' && self.spec.single_quotes)
                || (c == '`' && self.spec.backticks);
            if quoted {
                let start = i;
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    let ch = line[i..].chars().next().unwrap();
                    if ch == '\\' {
                        i += 2;
                        continue;
                    }
                    i += ch.len_utf8();
                    if ch == c {
                        closed = true;
                        break;
                    }
                }
                let stop = i.min(bytes.len());
                tokens.push(Token::new(TokenKind::String, &line[start..stop], start));
                if !closed {
                    state.in_string = Some(c);
                    return (tokens, state);
                }
                continue;
            }

            if c.is_ascii_digit() {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    let exponent_sign =
                        (ch == '+' || ch == '-') && matches!(bytes[i - 1] as char, 'e' | 'E');
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || exponent_sign {
                        i += 1;
                    } else {
                        break;
                    }
                }
                tokens.push(Token::new(TokenKind::Number, &line[start..i], start));
                continue;
            }

            if is_ident_start(c) {
                let start = i;
                i += c.len_utf8();
                while i < bytes.len() {
                    let ch = line[i..].chars().next().unwrap();
                    if is_ident_char(ch) {
                        i += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &line[start..i];
                let prev = tokens.last();
                let after_dot = prev
                    .map(|t| t.kind == TokenKind::Operator && t.text.ends_with('.'))
                    .unwrap_or(false);
                let mut j = i;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
                let call_next = line[j..].starts_with('(')
                    || line[j..].starts_with("!(")
                    || line[j..].starts_with("!{");
                let kind = if self.spec.is_keyword(word) {
                    TokenKind::Keyword
                } else if after_dot {
                    TokenKind::Property
                } else if self.spec.is_type(word) {
                    TokenKind::Type
                } else if call_next {
                    TokenKind::Function
                } else if word.len() > 1
                    && word
                        .chars()
                        .all(|ch| ch.is_uppercase() || ch.is_ascii_digit() || ch == '_')
                {
                    TokenKind::Constant
                } else if word
                    .chars()
                    .next()
                    .map(|ch| ch.is_uppercase())
                    .unwrap_or(false)
                {
                    TokenKind::Type
                } else {
                    TokenKind::Variable
                };
                tokens.push(Token::new(kind, word, start));
                continue;
            }

            if "=+-*/%<>!&|^~?:.".contains(c) {
                let start = i;
                while i < bytes.len() && "=+-*/%<>!&|^~?:.".contains(bytes[i] as char) {
                    i += 1;
                }
                tokens.push(Token::new(TokenKind::Operator, &line[start..i], start));
                continue;
            }

            if "(){}[],;".contains(c) {
                let start = i;
                tokens.push(Token::new(TokenKind::Punctuation, &line[i..i + 1], start));
                i += 1;
                continue;
            }

            let start = i;
            i += c.len_utf8();
            tokens.push(Token::new(TokenKind::Plain, &line[start..i], start));
        }

        (tokens, state)
    }
}

/// JSON gets key/property highlighting: strings before a colon are properties.
struct JsonHighlighter(SyntaxLanguage);

impl Language for JsonHighlighter {
    fn id(&self) -> LanguageId {
        LanguageId::Json
    }

    fn keywords(&self) -> &'static [&'static str] {
        self.0.keywords()
    }

    fn types(&self) -> &'static [&'static str] {
        self.0.types()
    }

    fn line_comment(&self) -> &'static str {
        ""
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    fn tokenize(&self, line: &str, state: LineState) -> (Vec<Token>, LineState) {
        let (mut tokens, state) = self.0.tokenize(line, state);
        for idx in 0..tokens.len() {
            if tokens[idx].kind != TokenKind::String {
                continue;
            }
            let after = tokens[idx + 1..]
                .iter()
                .find(|t| t.kind != TokenKind::Plain)
                .map(|t| t.text.as_str());
            if after == Some(":") {
                tokens[idx].kind = TokenKind::Property;
            }
        }
        (tokens, state)
    }
}

/// Markdown: headings, fences, emphasis, links and inline code.
struct MarkdownLanguage;

impl Language for MarkdownLanguage {
    fn id(&self) -> LanguageId {
        LanguageId::Markdown
    }

    fn line_comment(&self) -> &'static str {
        "<!--"
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        Some(("<!--", "-->"))
    }

    fn tokenize(&self, line: &str, mut state: LineState) -> (Vec<Token>, LineState) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let mut tokens = Vec::new();
            let indent = line.len() - trimmed.len();
            if indent > 0 {
                tokens.push(Token::new(TokenKind::Plain, &line[..indent], 0));
            }
            tokens.push(Token::new(TokenKind::Keyword, trimmed, indent));
            state.in_fence = !state.in_fence;
            return (tokens, state);
        }
        if state.in_fence {
            return (vec![Token::new(TokenKind::String, line, 0)], state);
        }
        if trimmed.starts_with("<!--") {
            return (vec![Token::new(TokenKind::Comment, line, 0)], state);
        }
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            let indent = line.len() - trimmed.len();
            let mut tokens = Vec::new();
            if indent > 0 {
                tokens.push(Token::new(TokenKind::Plain, &line[..indent], 0));
            }
            tokens.push(Token::new(TokenKind::Heading, &trimmed[..hashes], indent));
            let rest = &trimmed[hashes..];
            let text_len = rest.trim_end().len();
            tokens.push(Token::new(
                TokenKind::Heading,
                &rest[..text_len],
                indent + hashes,
            ));
            if rest.len() > text_len {
                tokens.push(Token::new(
                    TokenKind::Plain,
                    &rest[text_len..],
                    indent + text_len,
                ));
            }
            return (tokens, state);
        }
        (vec![Token::new(TokenKind::Plain, line, 0)], state)
    }
}

struct PlainLanguage;

impl Language for PlainLanguage {
    fn id(&self) -> LanguageId {
        LanguageId::PlainText
    }

    fn line_comment(&self) -> &'static str {
        ""
    }

    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    fn tokenize(&self, line: &str, state: LineState) -> (Vec<Token>, LineState) {
        if line.is_empty() {
            (Vec::new(), state)
        } else {
            (vec![Token::new(TokenKind::Plain, line, 0)], state)
        }
    }
}

pub fn make_language(id: LanguageId) -> Box<dyn Language> {
    language_for_id(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(id: LanguageId, line: &str) -> Vec<Token> {
        let lang = language_for_id(id);
        lang.tokenize(line, LineState::default()).0
    }

    #[test]
    fn rust_keywords_types_and_calls() {
        let tokens = lex(LanguageId::Rust, "fn main() -> Result<Vec<u8>, Error> {");
        assert!(tokens
            .iter()
            .any(|t| t.text == "fn" && t.kind == TokenKind::Keyword));
        assert!(tokens
            .iter()
            .any(|t| t.text == "Result" && t.kind == TokenKind::Type));
        assert!(tokens
            .iter()
            .any(|t| t.text == "main" && t.kind == TokenKind::Function));
    }

    #[test]
    fn numbers_include_hex_and_underscores() {
        let tokens = lex(LanguageId::Rust, "let x = 0xff_ff + 1.5e3;");
        let numbers: Vec<_> = tokens
            .iter()
            .filter(|t| t.kind == TokenKind::Number)
            .collect();
        assert_eq!(numbers.len(), 2);
    }

    #[test]
    fn json_keys_are_properties() {
        let lang = make_language(LanguageId::Json);
        let (tokens, _) = lang.tokenize("  \"name\": \"value\",", LineState::default());
        assert!(tokens
            .iter()
            .any(|t| t.text == "\"name\"" && t.kind == TokenKind::Property));
        assert!(tokens
            .iter()
            .any(|t| t.text == "\"value\"" && t.kind == TokenKind::String));
    }

    #[test]
    fn markdown_headings_and_fences() {
        let lang = language_for_id(LanguageId::Markdown);
        let (tokens, state) = lang.tokenize("## Title", LineState::default());
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Heading));
        let (_, state) = lang.tokenize("```rust", state);
        assert!(state.in_fence);
        let (tokens, state) = lang.tokenize("let x = 1;", state);
        assert_eq!(tokens[0].kind, TokenKind::String);
        let (_, state) = lang.tokenize("```", state);
        assert!(!state.in_fence);
    }

    #[test]
    fn python_decorators_and_comments() {
        let tokens = lex(LanguageId::Python, "@decorator  # note");
        assert_eq!(tokens[0].kind, TokenKind::Attribute);
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Comment));
    }

    #[test]
    fn language_detection_by_extension() {
        assert_eq!(language_for_path("a/b.ts").id(), LanguageId::TypeScript);
        assert_eq!(language_for_path("Cargo.toml").id(), LanguageId::Toml);
        assert_eq!(language_for_path("x.unknown").id(), LanguageId::PlainText);
    }
}
