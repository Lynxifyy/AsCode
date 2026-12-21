//! Keybindings: chord parsing, `when`-clause evaluation and multi-chord
//! resolution, modelled on VS Code's keybinding service.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: String,
}

impl KeyChord {
    pub fn parse(input: &str) -> Result<Self, KeymapError> {
        let mut chord = KeyChord {
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
            key: String::new(),
        };
        for part in input.split('+') {
            let p = part.trim();
            if p.is_empty() {
                return Err(KeymapError::EmptyChord);
            }
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "shift" => chord.shift = true,
                "alt" | "option" | "opt" => chord.alt = true,
                "cmd" | "command" | "meta" | "super" | "win" => chord.meta = true,
                _ => {
                    if !chord.key.is_empty() {
                        return Err(KeymapError::MultipleKeys(input.into()));
                    }
                    chord.key = normalize_key(p);
                }
            }
        }
        if chord.key.is_empty() {
            return Err(KeymapError::MissingKey(input.into()));
        }
        Ok(chord)
    }

    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.meta {
            parts.push("Meta".to_string());
        }
        parts.push(if self.key.len() == 1 {
            self.key.to_uppercase()
        } else {
            let mut chars = self.key.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        });
        parts.join("+")
    }
}

fn normalize_key(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "esc" | "escape" => "escape".into(),
        "return" | "enter" => "enter".into(),
        "del" | "delete" => "delete".into(),
        "space" | " " => "space".into(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapError {
    EmptyChord,
    MissingKey(String),
    MultipleKeys(String),
    BadWhen(String),
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeymapError::EmptyChord => write!(f, "empty key chord"),
            KeymapError::MissingKey(s) => write!(f, "key chord `{s}` has no key"),
            KeymapError::MultipleKeys(s) => write!(f, "key chord `{s}` has more than one key"),
            KeymapError::BadWhen(s) => write!(f, "invalid when clause: {s}"),
        }
    }
}

impl std::error::Error for KeymapError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhenExpr {
    True,
    False,
    Var(String),
    Not(Box<WhenExpr>),
    And(Box<WhenExpr>, Box<WhenExpr>),
    Or(Box<WhenExpr>, Box<WhenExpr>),
    Eq(Box<WhenExpr>, Box<WhenExpr>),
    Ne(Box<WhenExpr>, Box<WhenExpr>),
    Str(String),
}

impl WhenExpr {
    pub fn parse(input: &str) -> Result<WhenExpr, KeymapError> {
        let tokens = lex_when(input)?;
        let mut parser = WhenParser { tokens, pos: 0 };
        let expr = parser.parse_or()?;
        if parser.pos != parser.tokens.len() {
            return Err(KeymapError::BadWhen(input.into()));
        }
        Ok(expr)
    }

    pub fn eval(&self, ctx: &dyn Context) -> bool {
        match self {
            WhenExpr::True => true,
            WhenExpr::False => false,
            WhenExpr::Var(name) => truthy(ctx.value(name).as_deref()),
            WhenExpr::Str(s) => truthy(Some(s)),
            WhenExpr::Not(inner) => !inner.eval(ctx),
            WhenExpr::And(a, b) => a.eval(ctx) && b.eval(ctx),
            WhenExpr::Or(a, b) => a.eval(ctx) || b.eval(ctx),
            WhenExpr::Eq(a, b) => a.value(ctx) == b.value(ctx),
            WhenExpr::Ne(a, b) => a.value(ctx) != b.value(ctx),
        }
    }

    /// The raw string value of an operand, used for `==` and `!=`.
    pub fn value(&self, ctx: &dyn Context) -> Option<String> {
        match self {
            WhenExpr::True => Some("true".into()),
            WhenExpr::False => Some("false".into()),
            WhenExpr::Str(s) => Some(s.clone()),
            WhenExpr::Var(name) => ctx.value(name),
            other => Some(if other.eval(ctx) { "true" } else { "false" }.into()),
        }
    }
}

fn truthy(value: Option<&str>) -> bool {
    match value {
        Some(v) => !v.is_empty() && v != "false" && v != "0",
        None => false,
    }
}

/// Key/context lookup for `when` clauses. `true`/`false` are the usual
/// values; strings enable comparisons like `resourceExtname == '.rs'`.
pub trait Context {
    fn value(&self, key: &str) -> Option<String>;
}

impl<F> Context for F
where
    F: Fn(&str) -> Option<String>,
{
    fn value(&self, key: &str) -> Option<String> {
        self(key)
    }
}

/// A simple map-backed context for tests and the workbench.
#[derive(Debug, Clone, Default)]
pub struct ContextMap {
    values: HashMap<String, String>,
}

impl ContextMap {
    pub fn new() -> Self {
        ContextMap::default()
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) -> &mut Self {
        self.values.insert(key.to_string(), value.into());
        self
    }

    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        self.set(key, value);
        self
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let mut map = ContextMap::new();
        for (k, v) in pairs {
            map.set(k, *v);
        }
        map
    }
}

impl Context for ContextMap {
    fn value(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WhenToken {
    Ident(String),
    Str(String),
    Bang,
    AndAnd,
    OrOr,
    EqEq,
    NotEq,
    LParen,
    RParen,
}

fn lex_when(input: &str) -> Result<Vec<WhenToken>, KeymapError> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '!' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                out.push(WhenToken::NotEq);
                i += 2;
            }
            '!' => {
                out.push(WhenToken::Bang);
                i += 1;
            }
            '&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                out.push(WhenToken::AndAnd);
                i += 2;
            }
            '|' if i + 1 < bytes.len() && bytes[i + 1] == b'|' => {
                out.push(WhenToken::OrOr);
                i += 2;
            }
            '=' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                out.push(WhenToken::EqEq);
                i += 2;
            }
            '(' => {
                out.push(WhenToken::LParen);
                i += 1;
            }
            ')' => {
                out.push(WhenToken::RParen);
                i += 1;
            }
            '\'' => {
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && bytes[j] != b'\'' {
                    j += 1;
                }
                if j >= bytes.len() {
                    return Err(KeymapError::BadWhen(input.into()));
                }
                out.push(WhenToken::Str(input[start..j].to_string()));
                i = j + 1;
            }
            c if c.is_alphanumeric() || "_.:-".contains(c) => {
                let start = i;
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    if ch.is_alphanumeric() || "_.:-".contains(ch) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                out.push(WhenToken::Ident(input[start..i].to_string()));
            }
            _ => return Err(KeymapError::BadWhen(input.into())),
        }
    }
    Ok(out)
}

struct WhenParser {
    tokens: Vec<WhenToken>,
    pos: usize,
}

impl WhenParser {
    fn peek(&self) -> Option<&WhenToken> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Result<WhenExpr, KeymapError> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(WhenToken::OrOr)) {
            self.pos += 1;
            let right = self.parse_and()?;
            left = WhenExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<WhenExpr, KeymapError> {
        let mut left = self.parse_cmp()?;
        while matches!(self.peek(), Some(WhenToken::AndAnd)) {
            self.pos += 1;
            let right = self.parse_cmp()?;
            left = WhenExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<WhenExpr, KeymapError> {
        let left = self.parse_unary()?;
        match self.peek() {
            Some(WhenToken::EqEq) => {
                self.pos += 1;
                Ok(WhenExpr::Eq(Box::new(left), Box::new(self.parse_unary()?)))
            }
            Some(WhenToken::NotEq) => {
                self.pos += 1;
                Ok(WhenExpr::Ne(Box::new(left), Box::new(self.parse_unary()?)))
            }
            _ => Ok(left),
        }
    }

    fn parse_unary(&mut self) -> Result<WhenExpr, KeymapError> {
        if matches!(self.peek(), Some(WhenToken::Bang)) {
            self.pos += 1;
            return Ok(WhenExpr::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_atom()
    }

    fn parse_atom(&mut self) -> Result<WhenExpr, KeymapError> {
        let token = self
            .peek()
            .cloned()
            .ok_or_else(|| KeymapError::BadWhen("unexpected end".into()))?;
        self.pos += 1;
        match token {
            WhenToken::LParen => {
                let inner = self.parse_or()?;
                if !matches!(self.peek(), Some(WhenToken::RParen)) {
                    return Err(KeymapError::BadWhen("missing )".into()));
                }
                self.pos += 1;
                Ok(inner)
            }
            WhenToken::Ident(name) => Ok(match name.as_str() {
                "true" => WhenExpr::True,
                "false" => WhenExpr::False,
                _ => WhenExpr::Var(name),
            }),
            WhenToken::Str(s) => Ok(WhenExpr::Str(s)),
            _ => Err(KeymapError::BadWhen("unexpected token".into())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keybinding {
    pub chords: Vec<KeyChord>,
    pub command: String,
    pub when: Option<WhenExpr>,
    pub args: Option<String>,
}

impl Keybinding {
    pub fn parse(chord: &str, command: &str) -> Result<Self, KeymapError> {
        let chords = chord
            .split_whitespace()
            .map(KeyChord::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if chords.is_empty() {
            return Err(KeymapError::EmptyChord);
        }
        Ok(Keybinding {
            chords,
            command: command.into(),
            when: None,
            args: None,
        })
    }

    pub fn with_when(mut self, when: &str) -> Result<Self, KeymapError> {
        self.when = Some(WhenExpr::parse(when)?);
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Command {
        command: String,
        args: Option<String>,
    },
    Pending,
    None,
}

#[derive(Debug, Default)]
pub struct Keymap {
    bindings: Vec<Keybinding>,
}

impl Keymap {
    pub fn new() -> Self {
        Keymap {
            bindings: Vec::new(),
        }
    }

    pub fn with_defaults() -> Self {
        let mut map = Keymap::new();
        let defaults = [
            ("ctrl+s", "workbench.action.files.save", None),
            ("ctrl+shift+s", "workbench.action.files.saveAs", None),
            ("ctrl+o", "workbench.action.files.openFile", None),
            ("ctrl+p", "workbench.action.quickOpen", None),
            ("ctrl+shift+p", "workbench.action.showCommands", None),
            ("ctrl+shift+f", "workbench.action.findInFiles", None),
            ("ctrl+t", "workbench.action.showAllSymbols", None),
            ("ctrl+f", "actions.find", Some("editorFocus")),
            (
                "ctrl+space",
                "editor.action.triggerSuggest",
                Some("editorFocus"),
            ),
            ("ctrl+\\", "workbench.action.splitEditor", None),
            (
                "ctrl+h",
                "editor.action.startFindReplaceAction",
                Some("editorFocus"),
            ),
            ("ctrl+z", "undo", Some("editorFocus")),
            ("ctrl+shift+z", "redo", Some("editorFocus")),
            ("ctrl+y", "redo", Some("editorFocus")),
            ("ctrl+/", "editor.action.commentLine", Some("editorFocus")),
            ("ctrl+backspace", "deleteWordLeft", Some("editorFocus")),
            ("ctrl+delete", "deleteWordRight", Some("editorFocus")),
            ("ctrl+shift+backspace", "deleteAllLeft", Some("editorFocus")),
            ("ctrl+shift+delete", "deleteAllRight", Some("editorFocus")),
            ("ctrl+j", "editor.action.joinLines", Some("editorFocus")),
            (
                "shift+alt+i",
                "editor.action.insertCursorAtEndOfEachLineSelected",
                Some("editorFocus"),
            ),
            (
                "alt+up",
                "editor.action.moveLinesUpAction",
                Some("editorFocus"),
            ),
            (
                "alt+down",
                "editor.action.moveLinesDownAction",
                Some("editorFocus"),
            ),
            (
                "shift+alt+down",
                "editor.action.copyLinesDownAction",
                Some("editorFocus"),
            ),
            (
                "shift+alt+up",
                "editor.action.copyLinesUpAction",
                Some("editorFocus"),
            ),
            (
                "ctrl+d",
                "editor.action.addSelectionToNextFindMatch",
                Some("editorFocus"),
            ),
            (
                "ctrl+alt+down",
                "editor.action.insertCursorBelow",
                Some("editorFocus"),
            ),
            (
                "ctrl+alt+up",
                "editor.action.insertCursorAbove",
                Some("editorFocus"),
            ),
            (
                "ctrl+shift+k",
                "editor.action.deleteLines",
                Some("editorFocus"),
            ),
            (
                "ctrl+enter",
                "editor.action.insertLineAfter",
                Some("editorFocus"),
            ),
            (
                "ctrl+tab",
                "workbench.action.quickOpenPreviousRecentlyUsedEditor",
                None,
            ),
            ("ctrl+w", "workbench.action.closeActiveEditor", None),
            ("ctrl+b", "workbench.action.toggleSidebarVisibility", None),
            ("ctrl+`", "workbench.action.terminal.toggleTerminal", None),
            ("f2", "editor.action.rename", Some("editorFocus")),
            ("f12", "editor.action.revealDefinition", Some("editorFocus")),
            (
                "shift+f12",
                "editor.action.revealReferences",
                Some("editorFocus"),
            ),
            (
                "ctrl+shift+o",
                "workbench.action.gotoSymbol",
                Some("editorFocus"),
            ),
            (
                "shift+alt+f",
                "editor.action.formatDocument",
                Some("editorFocus"),
            ),
            ("ctrl+g", "workbench.action.gotoLine", Some("editorFocus")),
            ("ctrl+shift+e", "workbench.view.explorer", None),
            ("ctrl+shift+f", "workbench.view.search", None),
            ("ctrl+shift+g", "workbench.view.scm", None),
            ("ctrl+shift+d", "workbench.view.run", None),
            ("ctrl+shift+x", "workbench.view.extensions", None),
            (
                "escape",
                "workbench.action.closeQuickOpen",
                Some("inQuickOpen"),
            ),
        ];
        for (chord, command, when) in defaults {
            let mut binding =
                Keybinding::parse(chord, command).expect("default keybinding is valid");
            if let Some(when) = when {
                binding = binding
                    .with_when(when)
                    .expect("default when clause is valid");
            }
            map.bindings.push(binding);
        }
        map
    }

    pub fn bindings(&self) -> &[Keybinding] {
        &self.bindings
    }

    pub fn register(&mut self, binding: Keybinding) {
        self.bindings.push(binding);
    }

    /// Later registrations win, matching VS Code's rule.
    pub fn lookup(&self, chord: &KeyChord, ctx: &dyn Context) -> Option<&Keybinding> {
        self.bindings.iter().rev().find(|b| {
            b.chords.len() == 1
                && b.chords[0] == *chord
                && b.when.as_ref().map(|w| w.eval(ctx)).unwrap_or(true)
        })
    }

    pub fn continuations(&self, prefix: &[KeyChord]) -> Vec<&Keybinding> {
        self.bindings
            .iter()
            .filter(|b| b.chords.len() > prefix.len() && b.chords[..prefix.len()] == *prefix)
            .collect()
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Result<Self, KeymapError> {
        let mut map = Keymap::new();
        for (chord, command) in pairs {
            map.register(Keybinding::parse(chord, command)?);
        }
        Ok(map)
    }

    pub fn display_map(&self) -> HashMap<String, String> {
        self.bindings
            .iter()
            .map(|b| {
                (
                    b.command.clone(),
                    b.chords
                        .iter()
                        .map(|c| c.display())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .collect()
    }
}

/// Stateful resolver for multi-chord bindings such as `ctrl+k ctrl+s`.
#[derive(Debug, Default)]
pub struct Resolver {
    pending: Vec<KeyChord>,
}

impl Resolver {
    pub fn new() -> Self {
        Resolver {
            pending: Vec::new(),
        }
    }

    pub fn pending(&self) -> &[KeyChord] {
        &self.pending
    }

    pub fn reset(&mut self) {
        self.pending.clear();
    }

    pub fn press(&mut self, keymap: &Keymap, chord: KeyChord, ctx: &dyn Context) -> Resolution {
        self.pending.push(chord);
        let hit = keymap.bindings().iter().rev().find(|b| {
            b.chords == self.pending && b.when.as_ref().map(|w| w.eval(ctx)).unwrap_or(true)
        });
        if let Some(binding) = hit {
            let resolution = Resolution::Command {
                command: binding.command.clone(),
                args: binding.args.clone(),
            };
            self.pending.clear();
            return resolution;
        }
        if !keymap.continuations(&self.pending).is_empty() {
            return Resolution::Pending;
        }
        self.pending.clear();
        Resolution::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifiers_and_aliases() {
        let chord = KeyChord::parse("cmd+option+shift+k").unwrap();
        assert!(chord.meta && chord.alt && chord.shift);
        assert_eq!(chord.key, "k");
        assert_eq!(chord.display(), "Shift+Alt+Meta+K");
    }

    #[test]
    fn rejects_invalid_chords() {
        assert!(KeyChord::parse("ctrl+").is_err());
        assert!(KeyChord::parse("ctrl+a+b").is_err());
        assert!(KeyChord::parse("+").is_err());
    }

    #[test]
    fn when_clauses_evaluate() {
        let expr = WhenExpr::parse("editorFocus && !inQuickOpen || terminalFocus").unwrap();
        let ctx = ContextMap::from_pairs(&[
            ("editorFocus", "true"),
            ("inQuickOpen", "false"),
            ("terminalFocus", "false"),
        ]);
        assert!(expr.eval(&ctx));
        let expr = WhenExpr::parse("(editorFocus || terminalFocus) && !inQuickOpen").unwrap();
        assert!(expr.eval(&ctx));
        let expr = WhenExpr::parse("resourceExtname == '.rs'").unwrap();
        assert!(expr.eval(&ContextMap::from_pairs(&[("resourceExtname", ".rs")])));
        assert!(!expr.eval(&ContextMap::from_pairs(&[("resourceExtname", ".ts")])));
    }

    #[test]
    fn default_map_binds_core_commands() {
        let map = Keymap::with_defaults();
        let ctx = ContextMap::from_pairs(&[("editorFocus", "true")]);
        let chord = KeyChord::parse("ctrl+s").unwrap();
        assert_eq!(
            map.lookup(&chord, &ctx).unwrap().command,
            "workbench.action.files.save"
        );
        let undo = KeyChord::parse("ctrl+z").unwrap();
        assert_eq!(map.lookup(&undo, &ctx).unwrap().command, "undo");
        assert!(map.lookup(&undo, &ContextMap::new()).is_none());
    }

    #[test]
    fn default_map_binds_word_delete() {
        let map = Keymap::with_defaults();
        let ctx = ContextMap::from_pairs(&[("editorFocus", "true")]);
        for (chord, command) in [
            ("ctrl+backspace", "deleteWordLeft"),
            ("ctrl+delete", "deleteWordRight"),
        ] {
            let chord = KeyChord::parse(chord).unwrap();
            assert_eq!(map.lookup(&chord, &ctx).unwrap().command, command);
        }
    }

    #[test]
    fn default_map_binds_line_and_selection_helpers() {
        let map = Keymap::with_defaults();
        let ctx = ContextMap::from_pairs(&[("editorFocus", "true")]);
        for (chord, command) in [
            ("ctrl+shift+backspace", "deleteAllLeft"),
            ("ctrl+shift+delete", "deleteAllRight"),
            ("ctrl+j", "editor.action.joinLines"),
            (
                "shift+alt+i",
                "editor.action.insertCursorAtEndOfEachLineSelected",
            ),
            ("shift+alt+up", "editor.action.copyLinesUpAction"),
        ] {
            let chord = KeyChord::parse(chord).unwrap();
            assert_eq!(map.lookup(&chord, &ctx).unwrap().command, command);
        }
    }

    #[test]
    fn multi_chord_binding_resolves_in_two_presses() {
        let mut map = Keymap::new();
        map.register(Keybinding::parse("ctrl+k ctrl+s", "workbench.action.keybindings").unwrap());
        let mut resolver = Resolver::new();
        let none = ContextMap::new();
        assert_eq!(
            resolver.press(&map, KeyChord::parse("ctrl+k").unwrap(), &none),
            Resolution::Pending
        );
        match resolver.press(&map, KeyChord::parse("ctrl+s").unwrap(), &none) {
            Resolution::Command { command, .. } => {
                assert_eq!(command, "workbench.action.keybindings")
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(resolver.pending().is_empty());
    }

    #[test]
    fn later_bindings_win() {
        let mut map = Keymap::with_defaults();
        map.register(Keybinding::parse("ctrl+s", "custom.save").unwrap());
        let chord = KeyChord::parse("ctrl+s").unwrap();
        assert_eq!(
            map.lookup(&chord, &ContextMap::new()).unwrap().command,
            "custom.save"
        );
    }
}
