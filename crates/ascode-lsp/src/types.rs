//! Typed LSP results.
//!
//! The protocol returns loosely-typed JSON; these parsers turn the handful of
//! results the workbench uses into structs the UI can render without knowing
//! which of the several legal shapes the server chose.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    /// LSP `CompletionItemKind` (1 = Text … 25 = TypeParameter).
    pub kind: u8,
    pub detail: Option<String>,
    pub documentation: Option<String>,
    pub insert_text: String,
    pub sort_text: Option<String>,
    pub filter_text: Option<String>,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    pub text: String,
    pub range: Option<Range>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEdit {
    /// One entry per document, in the order the server listed them.
    pub changes: Vec<(String, Vec<TextEdit>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: Option<String>,
    /// LSP `SymbolKind` (1 = File … 26 = TypeParameter).
    pub kind: u8,
    pub range: Range,
    pub selection: Range,
    pub children: Vec<DocumentSymbol>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    pub kind: Option<String>,
    pub edit: Option<WorkspaceEdit>,
    pub preferred: bool,
    /// Present when the action is a server command rather than an edit.
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterInfo {
    pub label: String,
    pub documentation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub label: String,
    pub documentation: Option<String>,
    pub parameters: Vec<ParameterInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignatureHelp {
    pub signatures: Vec<Signature>,
    pub active_signature: usize,
    pub active_parameter: Option<usize>,
}

impl SignatureHelp {
    pub fn active(&self) -> Option<&Signature> {
        self.signatures.get(self.active_signature)
    }
}

fn position(value: &Value) -> Position {
    Position {
        line: value.get("line").and_then(Value::as_u64).unwrap_or(0) as u32,
        character: value.get("character").and_then(Value::as_u64).unwrap_or(0) as u32,
    }
}

pub fn range(value: &Value) -> Range {
    Range {
        start: value.get("start").map(position).unwrap_or_default(),
        end: value.get("end").map(position).unwrap_or_default(),
    }
}

/// Markdown, plain text, or a `{language, value}` code block.
fn markup(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
        _ => None,
    }
}

/// `MarkedString | MarkedString[] | MarkupContent`.
fn hover_contents(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(markup)
            .collect::<Vec<_>>()
            .join("\n\n"),
        other => markup(other).unwrap_or_default(),
    }
}

pub fn parse_completion(result: &Value) -> Vec<CompletionItem> {
    let items = match result {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("items")
            .and_then(Value::as_array)
            .map(|items| items.as_slice())
            .unwrap_or(&[]),
        _ => return Vec::new(),
    };
    items
        .iter()
        .map(|item| {
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let insert_text = item
                .get("insertText")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .or_else(|| {
                    item.get("textEdit")
                        .and_then(|edit| edit.get("newText"))
                        .and_then(Value::as_str)
                        .map(|s| s.to_string())
                })
                .unwrap_or_else(|| label.clone());
            CompletionItem {
                label,
                kind: item.get("kind").and_then(Value::as_u64).unwrap_or(1) as u8,
                detail: item
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string()),
                documentation: item.get("documentation").and_then(markup),
                insert_text,
                sort_text: item
                    .get("sortText")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string()),
                filter_text: item
                    .get("filterText")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string()),
                deprecated: item
                    .get("deprecated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || item
                        .get("tags")
                        .and_then(Value::as_array)
                        .is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(1))),
            }
        })
        .collect()
}

pub fn parse_hover(result: &Value) -> Option<Hover> {
    if result.is_null() {
        return None;
    }
    let contents = result.get("contents")?;
    let text = hover_contents(contents);
    if text.trim().is_empty() {
        return None;
    }
    Some(Hover {
        text,
        range: result.get("range").map(range),
    })
}

pub fn parse_locations(result: &Value) -> Vec<Location> {
    let entries: Vec<&Value> = match result {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![result],
        _ => return Vec::new(),
    };
    entries
        .into_iter()
        .filter_map(|entry| {
            // LocationLink uses targetUri/targetSelectionRange.
            let uri = entry
                .get("uri")
                .and_then(Value::as_str)
                .or_else(|| entry.get("targetUri").and_then(Value::as_str))?;
            let range_value = entry
                .get("range")
                .or_else(|| entry.get("targetSelectionRange"))
                .or_else(|| entry.get("targetRange"))?;
            Some(Location {
                uri: uri.to_string(),
                range: range(range_value),
            })
        })
        .collect()
}

pub fn parse_text_edits(value: &Value) -> Vec<TextEdit> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|edit| {
                    Some(TextEdit {
                        range: range(edit.get("range")?),
                        new_text: edit
                            .get("newText")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_workspace_edit(result: &Value) -> WorkspaceEdit {
    let mut changes: Vec<(String, Vec<TextEdit>)> = Vec::new();
    if let Some(map) = result.get("changes").and_then(Value::as_object) {
        for (uri, edits) in map {
            changes.push((uri.clone(), parse_text_edits(edits)));
        }
    }
    if let Some(list) = result.get("documentChanges").and_then(Value::as_array) {
        for change in list {
            let Some(uri) = change
                .get("textDocument")
                .and_then(|doc| doc.get("uri"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let edits = change
                .get("edits")
                .map(parse_text_edits)
                .unwrap_or_default();
            changes.push((uri.to_string(), edits));
        }
    }
    WorkspaceEdit { changes }
}

pub fn parse_symbols(result: &Value) -> Vec<DocumentSymbol> {
    let items = match result.as_array() {
        Some(items) => items,
        None => return Vec::new(),
    };
    // SymbolInformation (flat) carries `location`; DocumentSymbol carries `range`.
    let mut symbols: Vec<DocumentSymbol> = items
        .iter()
        .map(|item| {
            let location = item.get("location");
            let symbol_range = item
                .get("range")
                .or_else(|| location.and_then(|l| l.get("range")))
                .map(range)
                .unwrap_or_default();
            let selection = item
                .get("selectionRange")
                .map(range)
                .unwrap_or(symbol_range);
            DocumentSymbol {
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                detail: item
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string()),
                kind: item.get("kind").and_then(Value::as_u64).unwrap_or(1) as u8,
                range: symbol_range,
                selection,
                children: item.get("children").map(parse_symbols).unwrap_or_default(),
            }
        })
        .collect();
    symbols.retain(|symbol| !symbol.name.is_empty());
    symbols
}

/// One hit of a `workspace/symbol` search: a name, where it lives and which
/// container (module, crate, type) it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    pub name: String,
    pub container: String,
    pub uri: String,
    pub line: u32,
    pub character: u32,
}

/// `workspace/symbol` replies carry `SymbolInformation` (a `location` with a
/// range) or `WorkspaceSymbol` (a `location` that is only a URI reference).
pub fn parse_workspace_symbols(result: &Value) -> Vec<WorkspaceSymbol> {
    let items = match result.as_array() {
        Some(items) => items,
        None => return Vec::new(),
    };
    let symbols: Vec<WorkspaceSymbol> = items
        .iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?;
            if name.is_empty() {
                return None;
            }
            let location = item.get("location")?;
            let uri = location
                .get("uri")
                .or_else(|| location.get("targetUri"))
                .and_then(Value::as_str)?;
            let start = location
                .get("range")
                .or_else(|| location.get("targetSelectionRange"))
                .and_then(|r| r.get("start"));
            Some(WorkspaceSymbol {
                name: name.to_string(),
                container: item
                    .get("containerName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                uri: uri.to_string(),
                line: start
                    .and_then(|s| s.get("line"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                character: start
                    .and_then(|s| s.get("character"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
            })
        })
        .collect();
    symbols
}

pub fn parse_code_actions(result: &Value) -> Vec<CodeAction> {
    let items = match result.as_array() {
        Some(items) => items,
        None => return Vec::new(),
    };
    items
        .iter()
        .filter(|item| !item.get("disabled").map(|d| !d.is_null()).unwrap_or(false))
        .map(|item| CodeAction {
            title: item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            kind: item
                .get("kind")
                .and_then(Value::as_str)
                .map(|s| s.to_string()),
            edit: item
                .get("edit")
                .map(parse_workspace_edit)
                .filter(|edit| !edit.changes.is_empty()),
            command: item.get("command").and_then(|command| match command {
                Value::String(text) => Some(text.clone()),
                Value::Object(map) => map
                    .get("command")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string()),
                _ => None,
            }),
            preferred: item
                .get("isPreferred")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
        .collect()
}

pub fn parse_signature_help(result: &Value) -> SignatureHelp {
    let signatures = result
        .get("signatures")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|signature| Signature {
                    label: signature
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    documentation: signature.get("documentation").and_then(markup),
                    parameters: signature
                        .get("parameters")
                        .and_then(Value::as_array)
                        .map(|params| {
                            params
                                .iter()
                                .map(|param| ParameterInfo {
                                    label: match param.get("label") {
                                        Some(Value::String(text)) => text.clone(),
                                        Some(Value::Array(_)) => param
                                            .get("label")
                                            .map(label_from_offsets)
                                            .unwrap_or_default(),
                                        _ => String::new(),
                                    },
                                    documentation: param.get("documentation").and_then(markup),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    SignatureHelp {
        signatures,
        active_signature: result
            .get("activeSignature")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        active_parameter: result
            .get("activeParameter")
            .and_then(Value::as_u64)
            .map(|v| v as usize),
    }
}

/// `[start, end]` byte offsets into the signature label.
fn label_from_offsets(value: &Value) -> String {
    let Some(offsets) = value.as_array() else {
        return String::new();
    };
    let start = offsets.first().and_then(Value::as_u64).unwrap_or(0);
    let end = offsets.get(1).and_then(Value::as_u64).unwrap_or(start);
    format!("{start}..{end}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspace_symbols_read_both_location_shapes() {
        let reply = json!([
            {
                "name": "spawn",
                "kind": 12,
                "containerName": "process",
                "location": {
                    "uri": "file:///src/process.rs",
                    "range": {"start": {"line": 12, "character": 3}, "end": {"line": 12, "character": 8}}
                }
            },
            {"name": "Client", "location": {"uri": "file:///src/client.rs"}},
            {"name": "", "location": {"uri": "file:///src/empty.rs"}},
            {"name": "no_location"}
        ]);
        let symbols = parse_workspace_symbols(&reply);
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].name, "spawn");
        assert_eq!(symbols[0].container, "process");
        assert_eq!(symbols[0].uri, "file:///src/process.rs");
        assert_eq!((symbols[0].line, symbols[0].character), (12, 3));
        assert_eq!(symbols[1].name, "Client");
        assert_eq!(symbols[1].uri, "file:///src/client.rs");
        assert_eq!((symbols[1].line, symbols[1].character), (0, 0));
        assert!(parse_workspace_symbols(&json!(null)).is_empty());
    }

    #[test]
    fn completion_accepts_both_list_shapes() {
        let bare = json!([
            {"label": "println!", "kind": 3, "detail": "macro", "insertText": "println!()"},
            {"label": "Vec", "kind": 7, "documentation": {"kind": "markdown", "value": "**Vec**"}}
        ]);
        let items = parse_completion(&bare);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].label, "println!");
        assert_eq!(items[0].kind, 3);
        assert_eq!(items[0].insert_text, "println!()");
        assert_eq!(items[1].insert_text, "Vec");
        assert_eq!(items[1].documentation.as_deref(), Some("**Vec**"));

        let wrapped = json!({"isIncomplete": true, "items": [{"label": "x"}]});
        assert_eq!(parse_completion(&wrapped).len(), 1);
        assert!(parse_completion(&json!(null)).is_empty());
    }

    #[test]
    fn completion_reads_text_edit_and_deprecation() {
        let items = parse_completion(&json!([{
            "label": "old_fn",
            "textEdit": {"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 6}}, "newText": "new_fn()"},
            "tags": [1],
            "sortText": "0001"
        }]));
        assert_eq!(items[0].insert_text, "new_fn()");
        assert!(items[0].deprecated);
        assert_eq!(items[0].sort_text.as_deref(), Some("0001"));
    }

    #[test]
    fn hover_joins_marked_strings_and_keeps_the_range() {
        let hover = parse_hover(&json!({
            "contents": [{"language": "rust", "value": "fn main()"}, "Runs the program"],
            "range": {"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 8}}
        }))
        .expect("hover");
        assert_eq!(hover.text, "fn main()\n\nRuns the program");
        assert_eq!(hover.range.unwrap().start.line, 3);
        assert!(parse_hover(&json!(null)).is_none());
        assert!(parse_hover(&json!({"contents": ""})).is_none());
    }

    #[test]
    fn locations_cover_location_and_location_link() {
        let locations = parse_locations(&json!([
            {"uri": "file:///a.rs", "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}}},
            {"targetUri": "file:///b.rs", "targetSelectionRange": {"start": {"line": 9, "character": 0}, "end": {"line": 9, "character": 3}}, "targetRange": {"start": {"line": 9, "character": 0}, "end": {"line": 12, "character": 0}}}
        ]));
        assert_eq!(locations.len(), 2);
        assert_eq!(locations[0].uri, "file:///a.rs");
        assert_eq!(locations[1].uri, "file:///b.rs");
        assert_eq!(locations[1].range.start.line, 9);

        let single = parse_locations(
            &json!({"uri": "file:///c.rs", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}),
        );
        assert_eq!(single.len(), 1);
    }

    #[test]
    fn workspace_edit_reads_changes_and_document_changes() {
        let edit = parse_workspace_edit(&json!({
            "changes": {
                "file:///a.rs": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}}, "newText": "let"}]
            },
            "documentChanges": [{
                "textDocument": {"uri": "file:///b.rs", "version": 3},
                "edits": [{"range": {"start": {"line": 4, "character": 1}, "end": {"line": 4, "character": 2}}, "newText": "x"}]
            }]
        }));
        assert_eq!(edit.changes.len(), 2);
        assert_eq!(edit.changes[0].0, "file:///a.rs");
        assert_eq!(edit.changes[0].1[0].new_text, "let");
        assert_eq!(edit.changes[1].0, "file:///b.rs");
        assert_eq!(edit.changes[1].1[0].range.start.line, 4);
    }

    #[test]
    fn symbols_cover_hierarchical_and_flat_shapes() {
        let hierarchical = parse_symbols(&json!([{
            "name": "Counter",
            "kind": 5,
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 20, "character": 0}},
            "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 13}},
            "children": [{
                "name": "increment",
                "kind": 6,
                "range": {"start": {"line": 4, "character": 2}, "end": {"line": 8, "character": 2}},
                "selectionRange": {"start": {"line": 4, "character": 6}, "end": {"line": 4, "character": 15}}
            }]
        }]));
        assert_eq!(hierarchical.len(), 1);
        assert_eq!(hierarchical[0].name, "Counter");
        assert_eq!(hierarchical[0].children[0].name, "increment");
        assert_eq!(hierarchical[0].selection.start.character, 6);

        let flat = parse_symbols(&json!([{
            "name": "main",
            "kind": 12,
            "location": {"uri": "file:///a.rs", "range": {"start": {"line": 7, "character": 0}, "end": {"line": 9, "character": 0}}}
        }]));
        assert_eq!(flat[0].range.start.line, 7);
        assert!(flat[0].children.is_empty());
    }

    #[test]
    fn code_actions_read_edits_commands_and_disabled_entries() {
        let actions = parse_code_actions(&json!([
            {
                "title": "Add `use std::fmt;`",
                "kind": "quickfix",
                "isPreferred": true,
                "edit": {"changes": {"file:///a.rs": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "use std::fmt;\n"}]}}
            },
            {"title": "Run clippy", "command": {"title": "clippy", "command": "rust-analyzer.runClippy"}},
            {"title": "Broken", "disabled": {"reason": "not applicable"}}
        ]));
        assert_eq!(actions.len(), 2);
        assert!(actions[0].preferred);
        assert_eq!(actions[0].kind.as_deref(), Some("quickfix"));
        assert_eq!(actions[0].edit.as_ref().unwrap().changes.len(), 1);
        assert_eq!(
            actions[1].command.as_deref(),
            Some("rust-analyzer.runClippy")
        );
        assert!(actions[1].edit.is_none());
    }

    #[test]
    fn signature_help_tracks_the_active_parameter() {
        let help = parse_signature_help(&json!({
            "signatures": [{
                "label": "fn push(&mut self, value: T)",
                "documentation": "Appends an element.",
                "parameters": [{"label": "&mut self"}, {"label": "value: T", "documentation": {"kind": "markdown", "value": "the value"}}]
            }],
            "activeSignature": 0,
            "activeParameter": 1
        }));
        let active = help.active().expect("active signature");
        assert_eq!(active.parameters.len(), 2);
        assert_eq!(active.parameters[1].label, "value: T");
        assert_eq!(
            active.parameters[1].documentation.as_deref(),
            Some("the value")
        );
        assert_eq!(help.active_parameter, Some(1));
    }
}
