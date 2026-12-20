//! End-to-end proof that `textDocument/didChange` ranges are what a server
//! expects: a fixture server keeps its own copy of the document, applies the
//! changes it receives and echoes the result back in a diagnostic.
//!
//! Skipped (with a message) when no Python is available, like `process.rs`.

use std::time::Duration;

use ascode_lsp::{Client, Event, Position, ProcessServer, SyncKind, TextChange};

const FIXTURE_SERVER: &str = r#"
import json, sys

documents = {}

def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.decode().strip()
        if line == "":
            break
        if line.lower().startswith("content-length:"):
            length = int(line.split(":", 1)[1])
    return json.loads(sys.stdin.buffer.read(length))

def send(payload):
    body = json.dumps(payload).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()

def offset(text, position):
    lines = text.split("\n")
    base = sum(len(line) + 1 for line in lines[:position["line"]])
    return base + position["character"]

def apply(text, change):
    if "range" not in change:
        return change["text"]
    start = offset(text, change["range"]["start"])
    end = offset(text, change["range"]["end"])
    return text[:start] + change["text"] + text[end:]

def publish(uri):
    send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
        "uri": uri,
        "diagnostics": [{
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
            "severity": 1,
            "message": documents[uri],
            "source": "echo",
        }],
    }})

while True:
    message = read()
    if message is None:
        break
    method = message.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {
            "capabilities": {"textDocumentSync": {"openClose": True, "change": 2}},
        }})
    elif method == "initialized":
        pass
    elif method == "textDocument/didOpen":
        params = message["params"]["textDocument"]
        documents[params["uri"]] = params["text"]
        publish(params["uri"])
    elif method == "textDocument/didChange":
        params = message["params"]
        text = documents[params["textDocument"]["uri"]]
        for change in params["contentChanges"]:
            text = apply(text, change)
        documents[params["textDocument"]["uri"]] = text
        publish(params["textDocument"]["uri"])
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": message["id"], "result": None})
    elif method == "exit":
        break
"#;

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|candidate| {
        std::process::Command::new(candidate)
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    })
}

fn next_diagnostic(client: &mut Client<ProcessServer>) -> Option<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Diagnostics { diagnostics, .. }) =
            client.next_event_timeout(Duration::from_millis(200))
        {
            return diagnostics.first().map(|entry| entry.message.clone());
        }
    }
    None
}

#[test]
fn a_real_server_rebuilds_the_document_from_incremental_changes() {
    let Some(python) = python() else {
        eprintln!("skipping: no python interpreter for the fixture server");
        return;
    };
    let server =
        ProcessServer::spawn(python, &["-c", FIXTURE_SERVER]).expect("spawn fixture server");
    let mut client = Client::new(server);
    let init_id = client.initialize("file:///work", "AsCode test").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Response { id, .. }) =
            client.next_event_timeout(Duration::from_millis(200))
        {
            if id == init_id {
                break;
            }
        }
    }
    client.initialized().unwrap();
    assert_eq!(client.sync_kind(), SyncKind::Incremental);

    client
        .did_open("file:///work/a.rs", "rust", "fn main() {}\n")
        .unwrap();
    assert_eq!(
        next_diagnostic(&mut client).as_deref(),
        Some("fn main() {}\n")
    );

    // Two edits, expressed against successive versions of the document.
    client
        .did_change(
            "file:///work/a.rs",
            &[
                TextChange::new(
                    Position {
                        line: 0,
                        character: 3,
                    },
                    Position {
                        line: 0,
                        character: 7,
                    },
                    "other",
                ),
                TextChange::new(
                    Position {
                        line: 0,
                        character: 13,
                    },
                    Position {
                        line: 0,
                        character: 13,
                    },
                    "\nsecond line",
                ),
            ],
            "ignored by an incremental server",
        )
        .unwrap();
    assert_eq!(
        next_diagnostic(&mut client).as_deref(),
        Some("fn other() {}\nsecond line\n")
    );

    // A change that spans lines and shortens the document.
    client
        .did_change(
            "file:///work/a.rs",
            &[TextChange::new(
                Position {
                    line: 0,
                    character: 2,
                },
                Position {
                    line: 1,
                    character: 6,
                },
                "",
            )],
            "",
        )
        .unwrap();
    assert_eq!(next_diagnostic(&mut client).as_deref(), Some("fn line\n"));

    client.shutdown().unwrap();
    client.exit().unwrap();
}
