//! Language Server Protocol client: message framing, JSON-RPC request
//! tracking, document synchronization and diagnostics.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

use serde_json::{json, Value};

#[derive(Debug)]
pub enum LspError {
    Io(std::io::Error),
    Protocol(String),
    Serialization(serde_json::Error),
    ServerExited,
}

impl fmt::Display for LspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LspError::Io(e) => write!(f, "io error: {e}"),
            LspError::Protocol(m) => write!(f, "protocol error: {m}"),
            LspError::Serialization(e) => write!(f, "json error: {e}"),
            LspError::ServerExited => write!(f, "language server exited"),
        }
    }
}

impl std::error::Error for LspError {}

impl From<std::io::Error> for LspError {
    fn from(e: std::io::Error) -> Self {
        LspError::Io(e)
    }
}

impl From<serde_json::Error> for LspError {
    fn from(e: serde_json::Error) -> Self {
        LspError::Serialization(e)
    }
}

/// Wrap a JSON value in `Content-Length` framing.
pub fn encode_message(value: &Value) -> Result<Vec<u8>, LspError> {
    let body = serde_json::to_vec(value)?;
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    Ok(out)
}

/// Incremental frame decoder. Feed it bytes; get complete JSON messages back.
#[derive(Debug, Default)]
pub struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    pub fn new() -> Self {
        FrameReader { buffer: Vec::new() }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Value>, LspError> {
        self.buffer.extend_from_slice(bytes);
        let mut messages = Vec::new();
        loop {
            let Some(header_end) = find_subslice(&self.buffer, b"\r\n\r\n") else {
                break;
            };
            let header = String::from_utf8_lossy(&self.buffer[..header_end]).to_string();
            let mut length = None;
            for line in header.split("\r\n") {
                if let Some(value) = line.strip_prefix("Content-Length:") {
                    length = value.trim().parse::<usize>().ok();
                }
            }
            let Some(length) = length else {
                return Err(LspError::Protocol(format!(
                    "missing Content-Length in {header:?}"
                )));
            };
            let body_start = header_end + 4;
            if self.buffer.len() < body_start + length {
                break;
            }
            let body = self.buffer[body_start..body_start + length].to_vec();
            self.buffer.drain(..body_start + length);
            messages.push(serde_json::from_slice(&body)?);
        }
        Ok(messages)
    }

    pub fn pending_bytes(&self) -> usize {
        self.buffer.len()
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Transport abstraction so the client can be tested without a process.
pub trait Transport {
    fn send(&mut self, bytes: &[u8]) -> Result<(), LspError>;
    fn receive(&mut self) -> Result<Vec<Value>, LspError>;
}

/// A language server running as a child process, speaking LSP over stdio.
pub struct ProcessTransport {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl ProcessTransport {
    pub fn spawn(command: &str, args: &[&str]) -> Result<Self, LspError> {
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take().ok_or(LspError::ServerExited)?;
        let stdout = BufReader::new(child.stdout.take().ok_or(LspError::ServerExited)?);
        Ok(ProcessTransport {
            child,
            stdin,
            stdout,
        })
    }
}

impl Transport for ProcessTransport {
    fn send(&mut self, bytes: &[u8]) -> Result<(), LspError> {
        self.stdin.write_all(bytes)?;
        self.stdin.flush()?;
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<Value>, LspError> {
        let mut content_length = None;
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line)?;
            if read == 0 {
                return Err(LspError::ServerExited);
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(value) = trimmed.strip_prefix("Content-Length:") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
        let length =
            content_length.ok_or_else(|| LspError::Protocol("missing Content-Length".into()))?;
        let mut body = vec![0u8; length];
        self.stdout.read_exact(&mut body)?;
        Ok(vec![serde_json::from_slice(&body)?])
    }
}

impl Drop for ProcessTransport {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    Uninitialized,
    Initializing,
    Running,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub line: u32,
    pub character: u32,
    pub end_line: u32,
    pub end_character: u32,
    pub severity: u8,
    pub message: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Response {
        id: i64,
        result: Option<Value>,
        error: Option<Value>,
    },
    Notification {
        method: String,
        params: Value,
    },
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Diagnostics {
        uri: String,
        diagnostics: Vec<Diagnostic>,
    },
    Unhandled(Value),
}

pub struct Client<T: Transport> {
    transport: T,
    next_id: i64,
    state: ServerState,
    versions: BTreeMap<String, i32>,
    diagnostics: BTreeMap<String, Vec<Diagnostic>>,
    capabilities: Value,
}

impl<T: Transport> Client<T> {
    pub fn new(transport: T) -> Self {
        Client {
            transport,
            next_id: 1,
            state: ServerState::Uninitialized,
            versions: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            capabilities: Value::Null,
        }
    }

    pub fn state(&self) -> &ServerState {
        &self.state
    }

    pub fn server_capabilities(&self) -> &Value {
        &self.capabilities
    }

    pub fn diagnostics(&self, uri: &str) -> &[Diagnostic] {
        self.diagnostics
            .get(uri)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn all_diagnostics(&self) -> &BTreeMap<String, Vec<Diagnostic>> {
        &self.diagnostics
    }

    fn send_request(&mut self, method: &str, params: Value) -> Result<i64, LspError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.transport.send(&encode_message(&message)?)?;
        Ok(id)
    }

    fn send_notification(&mut self, method: &str, params: Value) -> Result<(), LspError> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.transport.send(&encode_message(&message)?)
    }

    pub fn initialize(&mut self, root_uri: &str, client_name: &str) -> Result<i64, LspError> {
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": client_name, "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "synchronization": { "dynamicRegistration": false, "didSave": true },
                    "completion": { "completionItem": { "snippetSupport": true } },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": { "linkSupport": true },
                    "rename": { "prepareSupport": true },
                    "publishDiagnostics": { "relatedInformation": true }
                },
                "workspace": { "workspaceFolders": true, "applyEdit": true }
            },
            "workspaceFolders": [{ "uri": root_uri, "name": "workspace" }]
        });
        self.state = ServerState::Initializing;
        self.send_request("initialize", params)
    }

    pub fn initialized(&mut self) -> Result<(), LspError> {
        self.state = ServerState::Running;
        self.send_notification("initialized", json!({}))
    }

    pub fn did_open(&mut self, uri: &str, language_id: &str, text: &str) -> Result<(), LspError> {
        self.versions.insert(uri.to_string(), 1);
        self.send_notification(
            "textDocument/didOpen",
            json!({
                "textDocument": { "uri": uri, "languageId": language_id, "version": 1, "text": text }
            }),
        )
    }

    /// Send a full-document change (simplest correct sync mode).
    pub fn did_change_full(&mut self, uri: &str, text: &str) -> Result<(), LspError> {
        let version = {
            let entry = self.versions.entry(uri.to_string()).or_insert(0);
            *entry += 1;
            *entry
        };
        self.send_notification(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }]
            }),
        )
    }

    pub fn did_save(&mut self, uri: &str, text: &str) -> Result<(), LspError> {
        self.send_notification(
            "textDocument/didSave",
            json!({ "textDocument": { "uri": uri }, "text": text }),
        )
    }

    pub fn did_close(&mut self, uri: &str) -> Result<(), LspError> {
        self.versions.remove(uri);
        self.diagnostics.remove(uri);
        self.send_notification(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        )
    }

    pub fn completion(&mut self, uri: &str, line: u32, character: u32) -> Result<i64, LspError> {
        self.send_request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )
    }

    pub fn hover(&mut self, uri: &str, line: u32, character: u32) -> Result<i64, LspError> {
        self.send_request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )
    }

    pub fn definition(&mut self, uri: &str, line: u32, character: u32) -> Result<i64, LspError> {
        self.send_request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )
    }

    pub fn rename(
        &mut self,
        uri: &str,
        line: u32,
        character: u32,
        new_name: &str,
    ) -> Result<i64, LspError> {
        self.send_request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "newName": new_name
            }),
        )
    }

    pub fn shutdown(&mut self) -> Result<i64, LspError> {
        let id = self.send_request("shutdown", Value::Null)?;
        self.state = ServerState::Shutdown;
        Ok(id)
    }

    pub fn exit(&mut self) -> Result<(), LspError> {
        self.send_notification("exit", Value::Null)
    }

    /// Pump one batch of messages from the transport and classify them.
    pub fn poll(&mut self) -> Result<Vec<Event>, LspError> {
        let messages = self.transport.receive()?;
        Ok(messages.iter().map(|m| self.handle(m)).collect())
    }

    /// Handle a decoded message, updating diagnostics and state.
    pub fn handle(&mut self, message: &Value) -> Event {
        if let Some(method) = message.get("method").and_then(|m| m.as_str()) {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            if message.get("id").is_some() {
                return Event::ServerRequest {
                    id: message["id"].clone(),
                    method: method.to_string(),
                    params,
                };
            }
            if method == "textDocument/publishDiagnostics" {
                let uri = params
                    .get("uri")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string();
                let diagnostics = params
                    .get("diagnostics")
                    .and_then(|d| d.as_array())
                    .map(|list| {
                        list.iter()
                            .map(parse_diagnostic)
                            .collect::<Vec<Diagnostic>>()
                    })
                    .unwrap_or_default();
                self.diagnostics.insert(uri.clone(), diagnostics.clone());
                return Event::Diagnostics { uri, diagnostics };
            }
            return Event::Notification {
                method: method.to_string(),
                params,
            };
        }
        if let Some(id) = message.get("id").and_then(|i| i.as_i64()) {
            let result = message.get("result").cloned();
            let error = message.get("error").cloned();
            if self.state == ServerState::Initializing && error.is_none() {
                if let Some(caps) = result.as_ref().and_then(|r| r.get("capabilities")) {
                    self.capabilities = caps.clone();
                }
            }
            return Event::Response { id, result, error };
        }
        Event::Unhandled(message.clone())
    }
}

fn parse_diagnostic(value: &Value) -> Diagnostic {
    let range = value.get("range").cloned().unwrap_or(Value::Null);
    let start = range.get("start").cloned().unwrap_or(Value::Null);
    let end = range.get("end").cloned().unwrap_or(Value::Null);
    Diagnostic {
        line: start.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        character: start.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        end_line: end.get("line").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        end_character: end.get("character").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        severity: value.get("severity").and_then(|v| v.as_u64()).unwrap_or(1) as u8,
        message: value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        source: value
            .get("source")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MemoryTransport {
        sent: Vec<Value>,
        incoming: Vec<Vec<u8>>,
        frames: FrameReader,
    }

    impl MemoryTransport {
        #[allow(dead_code)]
        fn push(&mut self, value: Value) {
            self.incoming.push(encode_message(&value).unwrap());
        }
    }

    impl Transport for MemoryTransport {
        fn send(&mut self, bytes: &[u8]) -> Result<(), LspError> {
            let mut reader = FrameReader::new();
            self.sent.extend(reader.feed(bytes)?);
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<Value>, LspError> {
            let batch = self.incoming.drain(..).flatten().collect::<Vec<u8>>();
            self.frames.feed(&batch)
        }
    }

    #[test]
    fn frames_messages_incrementally() {
        let mut reader = FrameReader::new();
        let frame = encode_message(&json!({"jsonrpc":"2.0","id":1,"result":null})).unwrap();
        let split = frame.len() / 2;
        assert!(reader.feed(&frame[..split]).unwrap().is_empty());
        let messages = reader.feed(&frame[split..]).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["id"], 1);
        assert_eq!(reader.pending_bytes(), 0);
    }

    #[test]
    fn initialize_handshake_records_capabilities() {
        let mut client = Client::new(MemoryTransport::default());
        let id = client.initialize("file:///work", "AsCode").unwrap();
        assert_eq!(id, 1);
        assert_eq!(*client.state(), ServerState::Initializing);
        let event = client.handle(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "capabilities": { "hoverProvider": true, "textDocumentSync": 1 } }
        }));
        assert!(matches!(event, Event::Response { id: 1, .. }));
        assert_eq!(client.server_capabilities()["hoverProvider"], true);
        client.initialized().unwrap();
        assert_eq!(*client.state(), ServerState::Running);
    }

    #[test]
    fn requests_increment_ids_and_carry_positions() {
        let mut client = Client::new(MemoryTransport::default());
        let a = client.completion("file:///a.rs", 3, 7).unwrap();
        let b = client.hover("file:///a.rs", 3, 7).unwrap();
        assert_eq!(b, a + 1);
        let transport = &client.transport;
        let sent = &transport.sent;
        assert_eq!(sent[0]["method"], "textDocument/completion");
        assert_eq!(sent[0]["params"]["position"]["line"], 3);
        assert_eq!(sent[0]["params"]["position"]["character"], 7);
    }

    #[test]
    fn document_versions_increment_on_change() {
        let mut client = Client::new(MemoryTransport::default());
        client
            .did_open("file:///a.rs", "rust", "fn main() {}")
            .unwrap();
        client
            .did_change_full("file:///a.rs", "fn main() { }")
            .unwrap();
        let transport = &client.transport;
        assert_eq!(transport.sent[0]["params"]["textDocument"]["version"], 1);
        assert_eq!(transport.sent[1]["params"]["textDocument"]["version"], 2);
    }

    #[test]
    fn diagnostics_notifications_are_stored() {
        let mut client = Client::new(MemoryTransport::default());
        let event = client.handle(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": "file:///a.rs",
                "diagnostics": [{
                    "range": { "start": { "line": 2, "character": 4 }, "end": { "line": 2, "character": 9 } },
                    "severity": 1,
                    "message": "mismatched types",
                    "source": "rust-analyzer"
                }]
            }
        }));
        match event {
            Event::Diagnostics { uri, diagnostics } => {
                assert_eq!(uri, "file:///a.rs");
                assert_eq!(diagnostics[0].message, "mismatched types");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(client.diagnostics("file:///a.rs").len(), 1);
    }

    #[test]
    fn server_requests_are_surfaced() {
        let mut client = Client::new(MemoryTransport::default());
        let event = client.handle(&json!({
            "jsonrpc": "2.0",
            "id": "srv-1",
            "method": "workspace/configuration",
            "params": { "items": [] }
        }));
        assert!(matches!(event, Event::ServerRequest { .. }));
    }
}
