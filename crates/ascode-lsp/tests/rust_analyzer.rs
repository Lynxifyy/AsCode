//! Optional end-to-end check against a real `rust-analyzer`.
//!
//! Ignored by default because it needs the binary and takes tens of seconds:
//!
//! ```text
//! cargo test -p ascode-lsp --test rust_analyzer -- --ignored --nocapture
//! ```
//!
//! It builds a scratch crate, opens `src/main.rs`, waits for diagnostics, then
//! sends an incremental change and checks that the server reports the new
//! error. That is the only way to prove the ranges in `didChange` are what a
//! real server expects.

use std::path::Path;
use std::time::{Duration, Instant};

use ascode_lsp::{Client, Event, Position, ProcessServer, SyncKind, TextChange};

fn rust_analyzer() -> Option<String> {
    let ok = std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    ok.then(|| "rust-analyzer".to_string())
}

fn write_crate(dir: &Path) {
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "fn main() {\n    let x: i32 = \"not a number\";\n}\n",
    )
    .unwrap();
}

/// rust-analyzer answers `textDocument/diagnostic` instead of pushing after an
/// edit, so every change is followed by a pull. `settle` then reads events
/// until the server goes quiet, which is when the store is up to date.
fn pull(client: &mut Client<ProcessServer>, uri: &str) {
    let id = client.pull_diagnostics(uri).unwrap();
    assert!(id.is_some(), "rust-analyzer advertises diagnosticProvider");
}

/// Read events until the server has been quiet for `quiet`.
fn drain(client: &mut Client<ProcessServer>, quiet: Duration) {
    let mut quiet_since = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        while let Some(line) = client.transport_mut().stderr_line() {
            if !line.contains("notify error") {
                println!("stderr: {line}");
            }
        }
        match client.next_event_timeout(Duration::from_millis(100)) {
            Some(event) => {
                if let Event::Diagnostics { diagnostics, .. } = &event {
                    println!(
                        "diagnostics: {:?}",
                        diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()
                    );
                }
                quiet_since = Instant::now();
            }
            None => {
                if quiet_since.elapsed() > quiet {
                    break;
                }
            }
        }
    }
}

/// Pull until the store satisfies `pred`. Servers answer a pull with "still
/// analysing" early on, so one answer is not enough.
fn poll_until(
    client: &mut Client<ProcessServer>,
    uri: &str,
    pred: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        drain(client, Duration::from_millis(500));
        let current = messages(client, uri);
        if pred(&current) || Instant::now() > deadline {
            return current;
        }
        pull(client, uri);
    }
}

fn messages(client: &Client<ProcessServer>, uri: &str) -> Vec<String> {
    client
        .diagnostics(uri)
        .iter()
        .map(|d| d.message.clone())
        .collect()
}

#[test]
#[ignore = "needs rust-analyzer and ~1 minute"]
fn rust_analyzer_accepts_incremental_changes() {
    let Some(program) = rust_analyzer() else {
        eprintln!("skipping: rust-analyzer is not installed");
        return;
    };
    let dir = std::env::temp_dir().join("ascode-ra-probe");
    let _ = std::fs::remove_dir_all(&dir);
    write_crate(&dir);
    let root_uri = format!("file://{}", dir.display());
    let uri = format!("{root_uri}/src/main.rs");

    let server = ProcessServer::spawn(&program, &[]).expect("spawn rust-analyzer");
    let mut client = Client::new(server);
    let init_id = client.initialize(&root_uri, "AsCode probe").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(Event::Response { id, .. }) =
            client.next_event_timeout(Duration::from_millis(500))
        {
            if id == init_id {
                break;
            }
        }
    }
    client.initialized().unwrap();
    println!("sync kind: {:?}", client.sync_kind());
    assert_eq!(client.sync_kind(), SyncKind::Incremental);

    client
        .did_open(
            &uri,
            "rust",
            "fn main() {\n    let x: i32 = \"not a number\";\n}\n",
        )
        .unwrap();
    let opened = poll_until(&mut client, &uri, |messages| !messages.is_empty());
    println!("after open: {opened:#?}");
    assert!(
        opened
            .iter()
            .any(|message| message.contains("mismatched types")),
        "rust-analyzer reported nothing on open"
    );

    // Fix the type error with an incremental change: `"not a number"` -> `42`.
    client
        .did_change(
            &uri,
            &[TextChange::new(
                Position {
                    line: 1,
                    character: 17,
                },
                Position {
                    line: 1,
                    character: 31,
                },
                "42",
            )],
            "",
        )
        .unwrap();
    let fixed = poll_until(&mut client, &uri, |messages| messages.is_empty());
    assert_eq!(
        fixed,
        Vec::<String>::new(),
        "the fixed document should be clean"
    );

    // Add a fresh error on its own line.
    client
        .did_change(
            &uri,
            &[TextChange::new(
                Position {
                    line: 2,
                    character: 0,
                },
                Position {
                    line: 2,
                    character: 0,
                },
                "    let y: u8 = \"nope\";\n",
            )],
            "",
        )
        .unwrap();
    let changed = poll_until(&mut client, &uri, |messages| {
        messages
            .iter()
            .any(|message| message.contains("expected u8"))
    });
    println!("after change: {changed:#?}");
    assert_eq!(
        changed.len(),
        1,
        "the fix and the new error must both have been applied: {changed:?}"
    );

    client.shutdown().unwrap();
    client.exit().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
