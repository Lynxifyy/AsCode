//! End-to-end test: spawn a real language server process, speak LSP over its
//! pipes, and check that diagnostics and completions arrive.
//!
//! The fixture server is a short Python program passed with `-c`, so nothing
//! outside this file has to exist for the test to run. If Python is missing the
//! test reports that and passes, which keeps `cargo test` green on minimal
//! machines without pretending the protocol was exercised.

use std::time::Duration;

use ascode_lsp::{parse_completion, Client, Event, ProcessServer, ServerState};

const FIXTURE_SERVER: &str = r#"
import json, sys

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

while True:
    message = read()
    if message is None:
        break
    method = message.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {
            "capabilities": {"textDocumentSync": 1, "completionProvider": {}, "hoverProvider": True},
            "serverInfo": {"name": "fixture", "version": "1.0"},
        }})
    elif method == "initialized":
        pass
    elif method == "textDocument/didOpen":
        uri = message["params"]["textDocument"]["uri"]
        text = message["params"]["textDocument"]["text"]
        diagnostics = []
        if "wobble" in text:
            diagnostics.append({
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 6}},
                "severity": 2,
                "message": "unexpected wobble",
                "source": "fixture",
            })
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
              "params": {"uri": uri, "diagnostics": diagnostics}})
    elif method == "textDocument/completion":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {
            "isIncomplete": False,
            "items": [{"label": "fixture_item", "kind": 3, "detail": "from the fixture"}],
        }})
    elif method == "workspace/configuration":
        send({"jsonrpc": "2.0", "id": message["id"], "result": [None]})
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

#[test]
fn speaks_lsp_to_a_real_process() {
    let Some(python) = python() else {
        eprintln!("skipping: no python interpreter for the fixture server");
        return;
    };
    let server =
        ProcessServer::spawn(python, &["-c", FIXTURE_SERVER]).expect("spawn fixture server");
    let mut client = Client::new(server);
    let init_id = client.initialize("file:///work", "AsCode test").unwrap();
    assert_eq!(*client.state(), ServerState::Initializing);

    let mut capabilities = serde_json::Value::Null;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Response { id, result, .. }) =
            client.next_event_timeout(Duration::from_millis(200))
        {
            if id == init_id {
                capabilities = result.expect("initialize result");
                break;
            }
        }
    }
    assert_eq!(capabilities["capabilities"]["hoverProvider"], true);
    assert_eq!(client.server_capabilities()["hoverProvider"], true);
    client.initialized().unwrap();
    assert_eq!(*client.state(), ServerState::Running);

    client
        .did_open("file:///work/a.rs", "rust", "wobble here\n")
        .unwrap();
    let mut diagnostics = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Diagnostics {
            uri,
            diagnostics: list,
        }) = client.next_event_timeout(Duration::from_millis(200))
        {
            assert_eq!(uri, "file:///work/a.rs");
            diagnostics = Some(list);
            break;
        }
    }
    let diagnostics = diagnostics.expect("publishDiagnostics arrived");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].message, "unexpected wobble");
    assert_eq!(diagnostics[0].severity, 2);
    assert_eq!(diagnostics[0].source.as_deref(), Some("fixture"));
    assert_eq!(client.diagnostics("file:///work/a.rs").len(), 1);

    let completion_id = client.completion("file:///work/a.rs", 0, 3).unwrap();
    assert_eq!(
        client.take_pending(completion_id).as_deref(),
        Some("textDocument/completion")
    );
    let mut items = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(Event::Response { id, result, .. }) =
            client.next_event_timeout(Duration::from_millis(200))
        {
            if id == completion_id {
                items = parse_completion(&result.unwrap_or_default());
                break;
            }
        }
    }
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "fixture_item");
    assert_eq!(items[0].detail.as_deref(), Some("from the fixture"));

    client.shutdown().unwrap();
    client.exit().unwrap();
}
