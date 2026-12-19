//! Language server supervision for the workbench.
//!
//! One thread per language owns a server process and a [`Client`]; the UI
//! thread only sends commands and drains responses, so a slow server can never
//! freeze the window. Servers are started lazily the first time a document of
//! that language is opened and only when the binary is actually installed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use ascode_lsp::{Client, Event, ProcessServer, TextChange};
use ascode_text::ChangeEvent;
use serde_json::{json, Value};

/// Turn the buffer's change log into `didChange` ranges, or `None` when the log
/// does not cover `synced_version..=version` and the caller has to send the
/// whole document instead.
pub fn incremental_changes(
    events: &[ChangeEvent],
    synced_version: u64,
    version: u64,
) -> Option<Vec<TextChange>> {
    let continuous = !events.is_empty()
        && events.len() as u64 == version.saturating_sub(synced_version)
        && events.first().map(|event| event.version) == Some(synced_version + 1)
        && events.last().map(|event| event.version) == Some(version);
    if !continuous {
        return None;
    }
    Some(
        events
            .iter()
            .map(|event| {
                TextChange::new(
                    ascode_lsp::Position {
                        line: event.range.start.line,
                        character: event.range.start.character,
                    },
                    ascode_lsp::Position {
                        line: event.range.end.line,
                        character: event.range.end.character,
                    },
                    event.inserted.clone(),
                )
            })
            .collect(),
    )
}

/// What the user asked for; the reply carries the same tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Completion,
    Hover,
    Definition,
    References,
    Rename,
    Format,
    Symbols,
    WorkspaceSymbols,
    CodeActions,
    Signature,
}

#[derive(Debug, Clone)]
pub struct ServerSpec {
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone)]
enum Command {
    Open {
        uri: String,
        language: String,
        text: String,
    },
    Change {
        uri: String,
        changes: Vec<ascode_lsp::TextChange>,
        text: String,
    },
    Save {
        uri: String,
        text: String,
    },
    Close {
        uri: String,
    },
    Request {
        token: u64,
        kind: Kind,
        uri: String,
        line: u32,
        character: u32,
        text: Option<String>,
        range: Option<(u32, u32, u32, u32)>,
    },
}

#[derive(Debug, Clone)]
pub enum Response {
    Ready {
        language: String,
    },
    Failed {
        language: String,
        message: String,
    },
    Diagnostics {
        uri: String,
        diagnostics: Vec<ascode_lsp::Diagnostic>,
    },
    Reply {
        token: u64,
        kind: Kind,
        result: Value,
    },
    ReplyFailed {
        kind: Kind,
        message: String,
    },
    Log {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Ready,
    Failed,
}

pub struct LspManager {
    senders: HashMap<String, Sender<Command>>,
    responses: Receiver<Response>,
    response_tx: Sender<Response>,
    specs: HashMap<String, ServerSpec>,
    states: HashMap<String, State>,
    /// Diagnostics by document URI, kept across tab switches.
    pub diagnostics: HashMap<String, Vec<ascode_lsp::Diagnostic>>,
    pub log: Vec<String>,
    next_token: u64,
}

impl LspManager {
    pub fn new(root: &Path, settings: &ascode_config::Settings) -> Self {
        let (response_tx, responses) = channel();
        let mut manager = LspManager {
            senders: HashMap::new(),
            responses,
            response_tx,
            specs: HashMap::new(),
            states: HashMap::new(),
            diagnostics: HashMap::new(),
            log: Vec::new(),
            next_token: 1,
        };
        manager.specs = configured_servers(settings);
        let _ = root;
        manager
    }

    /// Whether any server has been started for this session.
    pub fn any_started(&self) -> bool {
        !self.states.is_empty()
    }

    pub fn state(&self, language: &str) -> Option<State> {
        self.states.get(language).copied()
    }

    pub fn running(&self, language: &str) -> bool {
        self.state(language) == Some(State::Ready)
    }

    /// Start the server for `language` if it is configured and not yet running.
    pub fn ensure(&mut self, language: &str, root: &Path) {
        if self.senders.contains_key(language) || self.states.contains_key(language) {
            return;
        }
        let Some(spec) = self.specs.get(language).cloned() else {
            return;
        };
        let Some(program) = resolve_command(&spec.command) else {
            self.states.insert(language.to_string(), State::Failed);
            self.log.push(format!(
                "{}: `{}` is not installed ({}). Set `lsp.servers` in settings.json \
                 to point at a binary.",
                language,
                spec.command,
                searched_places()
            ));
            return;
        };
        let spec = ServerSpec {
            command: program.display().to_string(),
            args: spec.args,
        };
        let (sender, receiver) = channel();
        let responses = self.response_tx.clone();
        let language_owned = language.to_string();
        let root_uri = path_to_uri(root);
        std::thread::Builder::new()
            .name(format!("lsp-{language}"))
            .spawn(move || run_server(language_owned, spec, root_uri, receiver, responses))
            .expect("spawn language server thread");
        self.senders.insert(language.to_string(), sender);
        self.states.insert(language.to_string(), State::Starting);
    }

    fn send(&self, language: &str, command: Command) {
        if let Some(sender) = self.senders.get(language) {
            let _ = sender.send(command);
        }
    }

    pub fn open(&mut self, language: &str, path: &Path, text: &str) {
        self.send(
            language,
            Command::Open {
                uri: path_to_uri(path),
                language: language.to_string(),
                text: text.to_string(),
            },
        );
    }

    /// Sync the edits since the last change. Servers that only understand
    /// full sync still get `text`; the rest apply `changes` in order.
    pub fn change(
        &mut self,
        language: &str,
        path: &Path,
        changes: &[ascode_lsp::TextChange],
        text: &str,
    ) {
        self.send(
            language,
            Command::Change {
                uri: path_to_uri(path),
                changes: changes.to_vec(),
                text: text.to_string(),
            },
        );
    }

    pub fn save(&mut self, language: &str, path: &Path, text: &str) {
        self.send(
            language,
            Command::Save {
                uri: path_to_uri(path),
                text: text.to_string(),
            },
        );
    }

    pub fn close(&mut self, language: &str, path: &Path) {
        self.send(
            language,
            Command::Close {
                uri: path_to_uri(path),
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &mut self,
        language: &str,
        kind: Kind,
        path: &Path,
        line: u32,
        character: u32,
        text: Option<String>,
        range: Option<(u32, u32, u32, u32)>,
    ) -> Option<u64> {
        if !self.running(language) {
            return None;
        }
        let token = self.next_token;
        self.next_token += 1;
        self.send(
            language,
            Command::Request {
                token,
                kind,
                uri: path_to_uri(path),
                line,
                character,
                text,
                range,
            },
        );
        Some(token)
    }

    /// Drain everything the servers have produced since the last frame.
    pub fn poll(&mut self) -> Vec<Response> {
        let mut out = Vec::new();
        loop {
            match self.responses.try_recv() {
                Ok(response) => {
                    match &response {
                        Response::Ready { language } => {
                            self.states.insert(language.clone(), State::Ready);
                        }
                        Response::Failed { language, message } => {
                            self.states.insert(language.clone(), State::Failed);
                            self.log.push(format!("{language}: {message}"));
                        }
                        Response::Diagnostics { uri, diagnostics } => {
                            self.diagnostics.insert(uri.clone(), diagnostics.clone());
                        }
                        Response::Log { message } => {
                            self.log.push(message.clone());
                        }
                        _ => {}
                    }
                    out.push(response);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if self.log.len() > 200 {
            let drop = self.log.len() - 200;
            self.log.drain(0..drop);
        }
        out
    }

    pub fn diagnostics_for(&self, path: &Path) -> &[ascode_lsp::Diagnostic] {
        let uri = path_to_uri(path);
        self.diagnostics.get(&uri).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Default servers, overridden by `lsp.servers` in settings.
/// One language server entry for the Extensions view.
pub struct ServerInfo {
    pub language: String,
    pub command: String,
    pub args: Vec<String>,
}

/// Every configured server, ordered by language.
pub fn server_specs(settings: &ascode_config::Settings) -> Vec<ServerInfo> {
    let mut specs: Vec<ServerInfo> = configured_servers(settings)
        .into_iter()
        .map(|(language, spec)| ServerInfo {
            language,
            command: spec.command,
            args: spec.args,
        })
        .collect();
    specs.sort_by(|a, b| a.language.cmp(&b.language));
    specs
}

fn configured_servers(settings: &ascode_config::Settings) -> HashMap<String, ServerSpec> {
    let mut specs: HashMap<String, ServerSpec> = HashMap::new();
    let defaults: &[(&str, &str, &[&str])] = &[
        ("rust", "rust-analyzer", &[]),
        ("python", "pylsp", &[]),
        ("typescript", "typescript-language-server", &["--stdio"]),
        ("javascript", "typescript-language-server", &["--stdio"]),
        ("go", "gopls", &[]),
        ("c", "clangd", &[]),
        ("cpp", "clangd", &[]),
        ("lua", "lua-language-server", &[]),
        ("luau", "luau-lsp", &["lsp"]),
        ("json", "vscode-json-language-server", &["--stdio"]),
        ("bash", "bash-language-server", &["start"]),
    ];
    for (language, command, args) in defaults {
        specs.insert(
            (*language).to_string(),
            ServerSpec {
                command: (*command).to_string(),
                args: args.iter().map(|arg| (*arg).to_string()).collect(),
            },
        );
    }
    if let Some(overrides) = settings.get("lsp.servers") {
        if let Some(map) = overrides.as_object() {
            for (language, value) in map {
                let command = value
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if command.is_empty() {
                    specs.remove(language);
                    continue;
                }
                let args = value
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(Value::as_str)
                            .map(|arg| arg.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                specs.insert(language.clone(), ServerSpec { command, args });
            }
        }
    }
    specs
}

/// Directories searched after `PATH`.
///
/// Android apps get a `PATH` of `/sbin:/system/bin`, so a language server
/// installed by the user (Termux, or unpacked into the app's own data dir) is
/// never on it. The app's `bin/` and `extensions/bin/` are the documented
/// places to drop a server binary.
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    let paths = ascode_platform::PlatformPaths::resolve();
    dirs.push(paths.data_dir.join("bin"));
    dirs.push(paths.extensions_dir().join("bin"));
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".cargo/bin"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".luarocks/bin"));
    }
    // Termux, where a phone user can actually install servers.
    dirs.push(PathBuf::from("/data/data/com.termux/files/usr/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    dirs.push(PathBuf::from("/data/local/bin"));
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    dirs.dedup();
    dirs
}

/// The first `command` found on `PATH` or in [`search_dirs`].
pub fn resolve_command(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    if command.contains('/') {
        let path = Path::new(command);
        return path.is_file().then(|| path.to_path_buf());
    }
    search_dirs()
        .into_iter()
        .map(|dir| dir.join(command))
        .find(|candidate| candidate.is_file())
}

/// Human-readable list of the places a server is looked for.
pub fn searched_places() -> String {
    let dirs: Vec<String> = search_dirs()
        .iter()
        .map(|dir| dir.display().to_string())
        .collect();
    format!("looked in {}", dirs.join(", "))
}

/// `file://` URI for a path, percent-encoding the bytes that need it.
pub fn path_to_uri(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| PathBuf::from(path))
    };
    let mut out = String::from("file://");
    for byte in absolute.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Inverse of [`path_to_uri`]; returns `None` for other schemes.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == b'%' && index + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[index + 1..index + 3]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            bytes.push(raw[index]);
            index += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8(bytes).ok()?))
}

fn run_server(
    language: String,
    spec: ServerSpec,
    root_uri: String,
    commands: Receiver<Command>,
    responses: Sender<Response>,
) {
    let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
    let server = match ProcessServer::spawn(&spec.command, &args) {
        Ok(server) => server,
        Err(error) => {
            let _ = responses.send(Response::Failed {
                language,
                message: error.to_string(),
            });
            return;
        }
    };
    let mut client = Client::new(server);
    let init_id = match client.initialize(&root_uri, "AsCode") {
        Ok(id) => id,
        Err(error) => {
            let _ = responses.send(Response::Failed {
                language,
                message: error.to_string(),
            });
            return;
        }
    };

    // Wait for the initialize reply, answering configuration requests that
    // servers send before they finish starting up. stderr is forwarded so a
    // server that dies on start-up explains itself instead of just vanishing.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    let mut startup_error = None;
    while Instant::now() < deadline {
        while let Some(line) = client.transport_mut().stderr_line() {
            if startup_error.is_none() && !line.trim().is_empty() {
                startup_error = Some(line.clone());
            }
            let _ = responses.send(Response::Log {
                message: format!("{language}: {line}"),
            });
        }
        match client.next_event_timeout(Duration::from_millis(50)) {
            Some(Event::Response { id, .. }) if id == init_id => {
                ready = true;
                break;
            }
            Some(Event::ServerRequest { id, method, params }) => {
                answer_server_request(&mut client, &id, &method, &params);
            }
            Some(Event::Diagnostics { .. }) => {}
            Some(_) => {}
            None => {
                if !client.transport_mut().is_running() {
                    let message = startup_error
                        .clone()
                        .unwrap_or_else(|| "the server exited during startup".into());
                    let _ = responses.send(Response::Failed { language, message });
                    return;
                }
                continue;
            }
        }
    }
    if !ready || client.initialized().is_err() {
        let message = startup_error.unwrap_or_else(|| "initialize handshake timed out".into());
        let _ = responses.send(Response::Failed { language, message });
        return;
    }
    let _ = responses.send(Response::Ready {
        language: language.clone(),
    });

    // token -> kind, so a response can be tagged for the UI.
    let mut pending: HashMap<i64, (u64, Kind)> = HashMap::new();
    // Servers answer a pull taken mid-analysis with "nothing yet". One extra
    // pull shortly after an edit catches those without polling forever.
    let mut recheck: Option<(Instant, String)> = None;
    loop {
        if let Some((at, uri)) = recheck.clone() {
            if Instant::now() >= at {
                let _ = client.pull_diagnostics(&uri);
                recheck = None;
            }
        }
        let mut handled = false;
        while let Some(line) = client.transport_mut().stderr_line() {
            let _ = responses.send(Response::Log {
                message: format!("{language}: {line}"),
            });
        }
        while let Some(event) = client.next_event_timeout(Duration::from_millis(1)) {
            handled = true;
            match event {
                Event::Diagnostics { uri, diagnostics } => {
                    let _ = responses.send(Response::Diagnostics { uri, diagnostics });
                }
                Event::Response { id, result, error } => {
                    let Some((token, kind)) = pending.remove(&id) else {
                        continue;
                    };
                    match (result, error) {
                        (Some(result), _) => {
                            let _ = responses.send(Response::Reply {
                                token,
                                kind,
                                result,
                            });
                        }
                        (None, error) => {
                            let message = error
                                .as_ref()
                                .and_then(|error| error.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("request failed")
                                .to_string();
                            let _ = responses.send(Response::ReplyFailed { kind, message });
                        }
                    }
                }
                Event::ServerRequest { id, method, params } => {
                    answer_server_request(&mut client, &id, &method, &params);
                }
                Event::Notification { method, params } => {
                    if method == "window/showMessage" {
                        if let Some(message) = params.get("message").and_then(Value::as_str) {
                            let _ = responses.send(Response::Log {
                                message: message.to_string(),
                            });
                        }
                    }
                }
                Event::Unhandled(_) => {}
            }
        }

        let mut disconnected = false;
        loop {
            match commands.try_recv() {
                Ok(Command::Open {
                    uri,
                    language: id,
                    text,
                }) => {
                    let _ = client.did_open(&uri, &id, &text);
                    let _ = client.pull_diagnostics(&uri);
                }
                Ok(Command::Change {
                    uri,
                    changes,
                    text,
                }) => {
                    let _ = client.did_change(&uri, &changes, &text);
                    let _ = client.pull_diagnostics(&uri);
                    recheck = Some((Instant::now() + Duration::from_millis(700), uri));
                }
                Ok(Command::Save { uri, text }) => {
                    let _ = client.did_save(&uri, &text);
                    let _ = client.pull_diagnostics(&uri);
                }
                Ok(Command::Close { uri }) => {
                    let _ = client.did_close(&uri);
                }
                Ok(Command::Request {
                    token,
                    kind,
                    uri,
                    line,
                    character,
                    text,
                    range,
                }) => {
                    let result = match kind {
                        Kind::Completion => client.completion(&uri, line, character),
                        Kind::Hover => client.hover(&uri, line, character),
                        Kind::Definition => client.definition(&uri, line, character),
                        Kind::References => client.references(&uri, line, character, true),
                        Kind::Rename => {
                            client.rename(&uri, line, character, text.as_deref().unwrap_or(""))
                        }
                        Kind::Format => client.formatting(&uri, 4, true),
                        Kind::Symbols => client.document_symbols(&uri),
                        Kind::WorkspaceSymbols => {
                            client.workspace_symbols(text.as_deref().unwrap_or(""))
                        }
                        Kind::CodeActions => {
                            let (line, character, end_line, end_character) =
                                range.unwrap_or((line, character, line, character));
                            client.code_action(
                                &uri,
                                ascode_lsp::Range {
                                    start: ascode_lsp::Position { line, character },
                                    end: ascode_lsp::Position {
                                        line: end_line,
                                        character: end_character,
                                    },
                                },
                                &[],
                            )
                        }
                        Kind::Signature => client.signature_help(&uri, line, character),
                    };
                    match result {
                        Ok(id) => {
                            pending.insert(id, (token, kind));
                        }
                        Err(error) => {
                            let _ = responses.send(Response::ReplyFailed {
                                kind,
                                message: error.to_string(),
                            });
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            let _ = client.shutdown();
            let _ = client.exit();
            return;
        }
        if !handled {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn answer_server_request(
    client: &mut Client<ProcessServer>,
    id: &Value,
    method: &str,
    params: &Value,
) {
    match method {
        "workspace/configuration" => {
            let count = params
                .get("items")
                .and_then(Value::as_array)
                .map(|items| items.len())
                .unwrap_or(0);
            let _ = client.respond(id, Value::Array(vec![Value::Null; count]));
        }
        "workspace/workspaceFolders" => {
            let _ = client.respond(id, Value::Null);
        }
        "workspace/applyEdit" => {
            let _ = client.respond(
                id,
                json!({ "applied": false, "failureReason": "AsCode applies edits itself" }),
            );
        }
        "client/registerCapability" | "client/unregisterCapability" => {
            let _ = client.respond(id, Value::Null);
        }
        "window/workDoneProgress/create" => {
            let _ = client.respond(id, Value::Null);
        }
        "window/showMessageRequest" => {
            let _ = client.respond(id, Value::Null);
        }
        _ => {
            let _ = client.respond_error(id, -32601, "method not supported by AsCode");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip_including_escapes() {
        let path = Path::new("/work/my project/a b.rs");
        let uri = path_to_uri(path);
        assert_eq!(uri, "file:///work/my%20project/a%20b.rs");
        assert_eq!(uri_to_path(&uri).unwrap(), PathBuf::from(path));
        assert!(uri_to_path("https://example.com").is_none());
    }

    #[test]
    fn change_log_becomes_did_change_ranges() {
        let mut buffer = ascode_text::TextBuffer::new("fn main() {}\n");
        buffer.replace(
            ascode_text::Range::new(
                ascode_text::Position {
                    line: 0,
                    character: 3,
                },
                ascode_text::Position {
                    line: 0,
                    character: 7,
                },
            ),
            "other",
        );
        buffer.replace(
            ascode_text::Range::new(
                ascode_text::Position {
                    line: 0,
                    character: 13,
                },
                ascode_text::Position {
                    line: 0,
                    character: 13,
                },
            ),
            "\nsecond",
        );
        let version = buffer.version();
        let events = buffer.take_changes();
        let changes = incremental_changes(&events, 1, version).expect("continuous log");
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].start.character, 3);
        assert_eq!(changes[0].end.character, 7);
        assert_eq!(changes[0].text, "other");
        assert_eq!(changes[1].start.line, 0);
        assert_eq!(changes[1].text, "\nsecond");
        // Applying the ranges to the original text must reproduce the buffer.
        let mut text = String::from("fn main() {}\n");
        for change in &changes {
            let mut offset = 0;
            let lines: Vec<&str> = text.split('\n').collect();
            for line in lines.iter().take(change.start.line as usize) {
                offset += line.chars().count() + 1;
            }
            offset += change.start.character as usize;
            let start = offset;
            let mut end_offset = 0;
            for line in lines.iter().take(change.end.line as usize) {
                end_offset += line.chars().count() + 1;
            }
            let end = end_offset + change.end.character as usize;
            text.replace_range(start..end, &change.text);
        }
        assert_eq!(text, buffer.text());
    }

    #[test]
    fn a_gap_in_the_change_log_asks_for_full_text() {
        let mut buffer = ascode_text::TextBuffer::new("one\n");
        buffer.replace(
            ascode_text::Range::new(
                ascode_text::Position {
                    line: 0,
                    character: 0,
                },
                ascode_text::Position {
                    line: 0,
                    character: 3,
                },
            ),
            "two",
        );
        let version = buffer.version();
        let events = buffer.take_changes();
        // The caller already synced a later version: ranges would desync.
        assert!(incremental_changes(&events, version, version).is_none());
        assert!(incremental_changes(&[], 1, version).is_none());
        assert!(incremental_changes(&events, 1, version).is_some());
    }

    #[test]
    fn uninstalled_servers_are_not_started() {
        let settings = ascode_config::Settings::default();
        let mut manager = LspManager::new(Path::new("/tmp"), &settings);
        manager.specs.insert(
            "madeup".into(),
            ServerSpec {
                command: "definitely-not-a-real-binary-ascode".into(),
                args: Vec::new(),
            },
        );
        manager.ensure("madeup", Path::new("/tmp"));
        assert_eq!(manager.state("madeup"), Some(State::Failed));
        assert!(!manager.running("madeup"));
    }

    #[test]
    fn unknown_languages_are_ignored() {
        let settings = ascode_config::Settings::default();
        let mut manager = LspManager::new(Path::new("/tmp"), &settings);
        manager.ensure("brainfuck", Path::new("/tmp"));
        assert_eq!(manager.state("brainfuck"), None);
        assert_eq!(
            manager.request(
                "brainfuck",
                Kind::Hover,
                Path::new("/tmp/a.bf"),
                0,
                0,
                None,
                None
            ),
            None
        );
    }
}
