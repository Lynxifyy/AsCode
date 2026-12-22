//! The bridge: one line of JSON per command over TCP.
//!
//! Android has no `discord-ipc` socket to connect to, so presence has to reach
//! a machine that runs the Discord client. `ascode presence-bridge` is the other
//! half: it listens on the LAN (loopback by default), and forwards whatever it
//! is told to the local IPC socket. The wire format is deliberately trivial so
//! a bridge can be written in any language:
//!
//! ```text
//! -> {"op":"hello","client":"ascode/0.3.0"}
//! <- {"ok":true}
//! -> {"op":"activity","activity":{…}}
//! <- {"ok":true}
//! -> {"op":"clear"}
//! <- {"ok":true}
//! ```

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::{json, Value};

use crate::model::DiscordActivity;
use crate::transport::{PresenceError, PresenceTransport};

fn connect(address: &str) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_secs(3)))?;
    Ok(stream)
}

fn send(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    op: Value,
) -> Result<(), PresenceError> {
    let mut line =
        serde_json::to_string(&op).map_err(|e| PresenceError::Protocol(e.to_string()))?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reply = String::new();
    reader.read_line(&mut reply)?;
    if reply.trim().is_empty() {
        return Err(PresenceError::Closed);
    }
    let value: Value =
        serde_json::from_str(reply.trim()).map_err(|e| PresenceError::Protocol(e.to_string()))?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the bridge refused")
            .to_string();
        return Err(PresenceError::Protocol(message));
    }
    Ok(())
}

/// The Android-side client.
pub struct BridgeClient {
    address: String,
    stream: Option<TcpStream>,
    reader: Option<BufReader<TcpStream>>,
}

impl BridgeClient {
    pub fn new(address: impl Into<String>) -> Self {
        BridgeClient {
            address: address.into(),
            stream: None,
            reader: None,
        }
    }

    fn open(&mut self) -> Result<(), PresenceError> {
        if self.stream.is_some() {
            return Ok(());
        }
        let stream = connect(&self.address)
            .map_err(|e| PresenceError::NotRunning(format!("{}: {e}", self.address)))?;
        let reader = BufReader::new(stream.try_clone()?);
        self.stream = Some(stream);
        self.reader = Some(reader);
        let hello =
            json!({ "op": "hello", "client": concat!("ascode/", env!("CARGO_PKG_VERSION")) });
        let (stream, reader) = (self.stream.as_mut().unwrap(), self.reader.as_mut().unwrap());
        send(stream, reader, hello)
    }
}

impl PresenceTransport for BridgeClient {
    fn connect(&mut self) -> Result<(), PresenceError> {
        self.open()
    }

    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
        self.open()?;
        // The bridge carries the activity as our struct, not the RPC shape, so
        // either side can turn it into a payload with its own rules.
        let encoded =
            serde_json::to_value(activity).map_err(|e| PresenceError::Protocol(e.to_string()))?;
        let op = json!({ "op": "activity", "activity": encoded });
        let (Some(stream), Some(reader)) = (self.stream.as_mut(), self.reader.as_mut()) else {
            return Err(PresenceError::Closed);
        };
        if let Err(error) = send(stream, reader, op) {
            self.stream = None;
            self.reader = None;
            return Err(error);
        }
        Ok(())
    }

    fn clear_activity(&mut self) -> Result<(), PresenceError> {
        self.open()?;
        let (Some(stream), Some(reader)) = (self.stream.as_mut(), self.reader.as_mut()) else {
            return Err(PresenceError::Closed);
        };
        if let Err(error) = send(stream, reader, json!({ "op": "clear" })) {
            self.stream = None;
            self.reader = None;
            return Err(error);
        }
        Ok(())
    }

    fn disconnect(&mut self) {
        self.stream = None;
        self.reader = None;
    }

    fn connected(&self) -> bool {
        self.stream.is_some()
    }
}

/// The desktop side: listens and forwards to the real Discord socket.
pub struct BridgeServer {
    listener: TcpListener,
}

impl BridgeServer {
    pub fn bind(address: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        Ok(BridgeServer { listener })
    }

    pub fn local_address(&self) -> std::io::Result<std::net::SocketAddr> {
        self.listener.local_addr()
    }

    /// Serve until the listener is dropped. Each connection is handled in turn,
    /// which is all one editor (or one phone) needs.
    pub fn serve(&self, mut transport: Box<dyn PresenceTransport>) {
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else { continue };
            let _ = handle(stream, transport.as_mut());
        }
    }
}

fn handle(stream: TcpStream, transport: &mut dyn PresenceTransport) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(600)));
    let mut writer = stream.try_clone()?;
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let reply = match line {
            Ok(line) => answer(&line, transport),
            Err(error) => json!({ "ok": false, "error": error.to_string() }),
        };
        let mut text = reply.to_string();
        text.push('\n');
        writer.write_all(text.as_bytes())?;
        writer.flush()?;
    }
    Ok(())
}

fn answer(line: &str, transport: &mut dyn PresenceTransport) -> Value {
    let Ok(command) = serde_json::from_str::<Value>(line.trim()) else {
        return json!({ "ok": false, "error": "expected one JSON object per line" });
    };
    match command.get("op").and_then(Value::as_str) {
        Some("hello") => match transport.connect() {
            Ok(()) => json!({ "ok": true }),
            Err(error) => json!({ "ok": false, "error": error.to_string() }),
        },
        Some("activity") => {
            let activity = match serde_json::from_value::<DiscordActivity>(
                command.get("activity").cloned().unwrap_or(Value::Null),
            ) {
                Ok(activity) => activity,
                Err(error) => {
                    return json!({ "ok": false, "error": format!("activity is malformed: {error}") })
                }
            };
            match transport.set_activity(&activity) {
                Ok(()) => json!({ "ok": true }),
                Err(error) => json!({ "ok": false, "error": error.to_string() }),
            }
        }
        Some("clear") => match transport.clear_activity() {
            Ok(()) => json!({ "ok": true }),
            Err(error) => json!({ "ok": false, "error": error.to_string() }),
        },
        Some("ping") => json!({ "ok": true }),
        _ => json!({ "ok": false, "error": "unknown op" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActivityState, PresenceConfig, PresenceSnapshot};
    use std::sync::mpsc::{channel, Receiver, Sender};

    /// Records what reached the other side of the bridge.
    struct ChannelTransport {
        tx: Sender<String>,
    }

    impl PresenceTransport for ChannelTransport {
        fn connect(&mut self) -> Result<(), PresenceError> {
            self.tx.send("connect".into()).ok();
            Ok(())
        }
        fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
            self.tx
                .send(format!("activity:{}", activity.to_payload()))
                .ok();
            Ok(())
        }
        fn clear_activity(&mut self) -> Result<(), PresenceError> {
            self.tx.send("clear".into()).ok();
            Ok(())
        }
        fn disconnect(&mut self) {}
        fn connected(&self) -> bool {
            true
        }
    }

    fn start() -> (std::net::SocketAddr, Receiver<String>) {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel();
        std::thread::spawn(move || {
            let server = BridgeServer::bind("127.0.0.1:0").expect("bind");
            ready_tx.send(server.local_address().unwrap()).ok();
            server.serve(Box::new(ChannelTransport { tx }));
        });
        (ready_rx.recv().expect("the bridge address"), rx)
    }

    #[test]
    fn the_client_drives_the_server() {
        let (address, seen) = start();
        let mut client = BridgeClient::new(address.to_string());
        client.connect().expect("connect");
        assert_eq!(seen.recv().unwrap(), "connect");

        let mut snapshot = PresenceSnapshot::new(ActivityState::Active, 1_700_000_000);
        snapshot.file_name = Some("main.rs".into());
        let config = PresenceConfig::from_settings(&ascode_config::Settings::defaults());
        let activity = crate::formatter::build(&snapshot, &config).unwrap();
        client.set_activity(&activity).expect("activity");
        let frame = seen.recv().unwrap();
        assert!(frame.starts_with("activity:"));
        assert!(frame.contains("Editing main.rs"));

        client.clear_activity().expect("clear");
        assert_eq!(seen.recv().unwrap(), "clear");
        assert!(client.connected());
    }

    #[test]
    fn an_unknown_op_is_refused_without_dropping_the_connection() {
        let mut transport = ChannelTransport { tx: channel().0 };
        let reply = answer("{\"op\":\"nope\"}", &mut transport);
        assert_eq!(reply["ok"], false);
        let bad = answer("not json", &mut transport);
        assert_eq!(bad["ok"], false);
        let hello = answer("{\"op\":\"hello\"}", &mut transport);
        assert_eq!(hello["ok"], true);
    }

    #[test]
    fn a_malformed_activity_is_rejected() {
        let mut transport = ChannelTransport { tx: channel().0 };
        let reply = answer(
            "{\"op\":\"activity\",\"activity\":{\"x\":1}}",
            &mut transport,
        );
        assert_eq!(reply["ok"], false);
    }

    #[test]
    fn a_missing_bridge_is_reported_as_not_running() {
        let mut client = BridgeClient::new("127.0.0.1:1");
        let error = client.connect().expect_err("nothing listens on port 1");
        assert!(matches!(error, PresenceError::NotRunning(_)));
    }
}
