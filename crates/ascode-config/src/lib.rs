//! Settings for AsCode.
//!
//! `settings.json` is JSON with comments and trailing commas, exactly like
//! VS Code's. Settings are layered: built-in defaults, user settings, then
//! workspace settings. Objects merge deeply; everything else replaces.

use std::fmt;
use std::path::Path;

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub message: String,
    pub offset: usize,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ConfigError {}

/// Parse JSON with `//`, `/* */` comments and trailing commas.
pub fn parse_jsonc(text: &str) -> Result<Value, ConfigError> {
    let stripped = strip_jsonc(text)?;
    serde_json::from_str(&stripped).map_err(|e| ConfigError {
        message: e.to_string(),
        offset: e.line(),
    })
}

/// Remove comments and trailing commas. Removed bytes become spaces so error
/// offsets still point near the original location.
pub fn strip_jsonc(text: &str) -> Result<String, ConfigError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            out.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                in_string = true;
                out.push(b);
                i += 1;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                out.extend_from_slice(b"  ");
                i += 2;
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                        out.extend_from_slice(b"  ");
                        i += 2;
                        closed = true;
                        break;
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                if !closed {
                    return Err(ConfigError {
                        message: "unterminated block comment".into(),
                        offset: i,
                    });
                }
            }
            b',' => {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'}' || bytes[j] == b']') {
                    out.push(b' ');
                } else {
                    out.push(b',');
                }
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    if in_string {
        return Err(ConfigError {
            message: "unterminated string".into(),
            offset: i,
        });
    }
    String::from_utf8(out).map_err(|e| ConfigError {
        message: e.to_string(),
        offset: 0,
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    values: Map<String, Value>,
}

impl Settings {
    pub fn new() -> Self {
        Settings { values: Map::new() }
    }

    pub fn defaults() -> Self {
        let raw = serde_json::json!({
            "editor": {
                "fontSize": 14,
                "fontFamily": "monospace",
                "tabSize": 4,
                "insertSpaces": true,
                "wordWrap": "off",
                "lineNumbers": "on",
                "minimap": true,
                "renderWhitespace": "selection",
                "cursorBlinking": "blink",
                "formatOnSave": false,
                "tabCompletion": true,
                "rulers": [],
                "bracketPairColorization": true
            },
            "files": {
                "autoSave": "off",
                "autoSaveDelay": 1000,
                "exclude": { "**/.git": true, "**/node_modules": true, "**/target": true },
                "eol": "auto",
                "trimTrailingWhitespace": false,
                "insertFinalNewline": false,
                "associations": {}
            },
            "workbench": {
                "colorTheme": "AsCode Dark",
                "iconTheme": "default",
                "startupEditor": "welcomePage",
                "editorAssociations": {}
            },
            "search": {
                "exclude": { "**/node_modules": true, "**/target": true },
                "useIgnoreFiles": true,
                "maxResults": 2000
            },
            "terminal": {
                "integrated": { "shell": "", "fontSize": 13, "scrollback": 1000 }
            },
            "rust-analyzer": { "server": { "path": "rust-analyzer" } },
            "discord": {
                "enabled": true,
                "applicationId": "",
                "showFileName": true,
                "showWorkspace": true,
                "showLineCount": true,
                "showCursorPosition": true,
                "showLanguage": true,
                "showElapsedTime": true,
                "showCodeSnippet": false,
                "snippetMaxChars": 64,
                "idleTimeoutSeconds": 120,
                "backgroundGraceSeconds": 60,
                "transport": "auto",
                "bridgeAddress": "127.0.0.1:6466",
                "ignorePatterns": [
                    "**/.env",
                    "**/.env.*",
                    "**/*.pem",
                    "**/*.key",
                    "**/secrets/**",
                    "**/auth.json"
                ]
            },
            "ascode": {
                "telemetry": false,
                "updateChannel": "stable",
                "androidStorage": "app",
                "touchKeyboardAutoOpen": true
            }
        });
        Settings {
            values: raw.as_object().cloned().unwrap_or_default(),
        }
    }

    pub fn from_json(value: Value) -> Self {
        match value {
            Value::Object(map) => Settings { values: map },
            _ => Settings::new(),
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, ConfigError> {
        Ok(Settings::from_json(parse_jsonc(text)?))
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path.as_ref()).map_err(|e| ConfigError {
            message: e.to_string(),
            offset: 0,
        })?;
        Settings::from_str(&text)
    }

    pub fn as_value(&self) -> &Map<String, Value> {
        &self.values
    }

    pub fn to_pretty_string(&self) -> String {
        let pretty = serde_json::to_string_pretty(&self.values).unwrap_or_else(|_| "{}".into());
        // VS Code indents settings.json by four spaces; serde uses two.
        pretty
            .lines()
            .map(|line| {
                let depth = line.len() - line.trim_start_matches(' ').len();
                format!("{}{}", " ".repeat(depth * 2), &line[depth..])
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Deep-merge `overlay` on top of a copy of `self`.
    pub fn merged(&self, overlay: &Settings) -> Settings {
        let mut values = self.values.clone();
        merge_into(&mut values, &overlay.values);
        Settings { values }
    }

    /// Look up a setting. Settings files use flat dotted keys while built-in
    /// defaults are nested objects, so an exact key wins over a traversal.
    pub fn get(&self, dotted: &str) -> Option<&Value> {
        if let Some(value) = self.values.get(dotted) {
            return Some(value);
        }
        let mut current: Option<&Value> = None;
        for (i, part) in dotted.split('.').enumerate() {
            current = Some(if i == 0 {
                self.values.get(part)?
            } else {
                current?.get(part)?
            });
        }
        current
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| v.as_i64())
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(|v| v.as_bool())
    }

    pub fn set(&mut self, dotted: &str, value: Value) {
        let parts: Vec<&str> = dotted.split('.').collect();
        let mut current = &mut self.values;
        for part in &parts[..parts.len() - 1] {
            let entry = current
                .entry((*part).to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            current = entry.as_object_mut().unwrap();
        }
        current.insert(parts[parts.len() - 1].to_string(), value);
    }

    pub fn theme_name(&self) -> String {
        self.get_str("workbench.colorTheme")
            .unwrap_or("AsCode Dark")
            .to_string()
    }

    pub fn tab_size(&self) -> usize {
        self.get_i64("editor.tabSize").unwrap_or(4).clamp(1, 16) as usize
    }

    pub fn insert_spaces(&self) -> bool {
        self.get_bool("editor.insertSpaces").unwrap_or(true)
    }

    pub fn indent_unit(&self) -> String {
        if self.insert_spaces() {
            " ".repeat(self.tab_size())
        } else {
            "\t".to_string()
        }
    }

    /// Patterns hidden from the explorer and search, as configured.
    pub fn file_excludes(&self) -> Vec<String> {
        self.get("files.exclude")
            .and_then(|v| v.as_object())
            .map(|o| {
                o.iter()
                    .filter(|(_, v)| v.as_bool().unwrap_or(false))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Extra keybindings declared in settings (`ascode.keybindings`).
    pub fn extra_keybindings(&self) -> Vec<(String, String)> {
        self.get("ascode.keybindings")
            .and_then(|v| v.as_object())
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (s.to_string(), k.clone())))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn merge_into(base: &mut Map<String, Value>, overlay: &Map<String, Value>) {
    for (key, value) in overlay {
        match (base.get_mut(key), value) {
            (Some(Value::Object(base_obj)), Value::Object(overlay_obj)) => {
                merge_into(base_obj, overlay_obj)
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Resolve effective settings from defaults plus ordered overlays.
pub fn resolve(defaults: Settings, overlays: impl IntoIterator<Item = Settings>) -> Settings {
    overlays
        .into_iter()
        .fold(defaults, |acc, next| acc.merged(&next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_accepts_comments_and_trailing_commas() {
        let text = r#"{
            // a line comment
            "editor.tabSize": 2, /* inline */
            "files.exclude": { "**/target": true, },
        }"#;
        let value = parse_jsonc(text).unwrap();
        assert_eq!(value["editor.tabSize"], 2);
        assert_eq!(value["files.exclude"]["**/target"], true);
    }

    #[test]
    fn jsonc_keeps_comment_markers_inside_strings() {
        let value =
            parse_jsonc(r#"{ "url": "https://example.com//x", "glob": "**/*.rs" }"#).unwrap();
        assert_eq!(value["url"], "https://example.com//x");
        assert_eq!(value["glob"], "**/*.rs");
    }

    #[test]
    fn deep_merge_prefers_workspace() {
        let defaults = Settings::defaults();
        let user = Settings::from_str(r#"{ "editor": { "fontSize": 16, "tabSize": 2 } }"#).unwrap();
        let workspace = Settings::from_str(r#"{ "editor": { "tabSize": 8 } }"#).unwrap();
        let effective = resolve(defaults, [user, workspace]);
        assert_eq!(effective.get_i64("editor.fontSize"), Some(16));
        assert_eq!(effective.tab_size(), 8);
        assert_eq!(effective.indent_unit(), "        ");
    }

    #[test]
    fn dotted_set_and_get() {
        let mut settings = Settings::new();
        settings.set("a.b.c", Value::from(1));
        assert_eq!(settings.get_i64("a.b.c"), Some(1));
        assert_eq!(settings.get_i64("a.b"), None);
    }

    #[test]
    fn excludes_are_listed() {
        let settings = Settings::defaults();
        let excludes = settings.file_excludes();
        assert!(excludes.contains(&"**/node_modules".to_string()));
        assert!(!excludes.is_empty());
    }

    #[test]
    fn extra_keybindings_are_parsed() {
        let settings = Settings::from_str(
            r#"{ "ascode.keybindings": { "workbench.action.reload": "ctrl+r" } }"#,
        )
        .unwrap();
        assert_eq!(
            settings.extra_keybindings(),
            vec![("ctrl+r".to_string(), "workbench.action.reload".to_string())]
        );
    }
}
