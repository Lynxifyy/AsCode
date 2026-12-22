//! The desktop Discord IPC client.
//!
//! Discord exposes a local socket (`$XDG_RUNTIME_DIR/discord-ipc-0` on Linux,
//! `$TMPDIR/discord-ipc-0` on macOS, a named pipe on Windows) that speaks a
//! four-byte-opcode, four-byte-length framing around JSON. There is no SDK to
//! link and no account token involved, which is why this is the default on
//! desktop.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::model::DiscordActivity;
use crate::transport::{PresenceError, PresenceTransport};

pub const OP_HANDSHAKE: u32 = 0;
pub const OP_FRAME: u32 = 1;
pub const OP_CLOSE: u32 = 2;
pub const OP_PING: u32 = 3;
pub const OP_PONG: u32 = 4;

/// How long to wait for Discord's acknowledgement before assuming it will not
/// answer. A missing ack is not an error: the activity was still applied.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

/// Every path Discord may be listening on, most likely first.
pub fn candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        for i in 0..10 {
            paths.push(PathBuf::from(format!(r"\\.\pipe\discord-ipc-{i}")));
        }
    }
    #[cfg(unix)]
    {
        let mut roots: Vec<PathBuf> = Vec::new();
        for key in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
            if let Ok(dir) = std::env::var(key) {
                if !dir.is_empty() {
                    roots.push(PathBuf::from(dir));
                }
            }
        }
        // The snap and Flatpak builds get their own runtime directory.
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
            for sandbox in [
                "snap.discord",
                "app/com.discordapp.Discord",
                "app/com.discordapp.DiscordCanary",
            ] {
                roots.push(PathBuf::from(&dir).join(sandbox));
            }
        }
        roots.push(PathBuf::from("/tmp"));
        let mut seen = std::collections::BTreeSet::new();
        for root in roots {
            for i in 0..10 {
                let path = root.join(format!("discord-ipc-{i}"));
                if seen.insert(path.clone()) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

fn open(path: &Path) -> std::io::Result<Stream> {
    #[cfg(unix)]
    {
        let stream = Stream::connect(path)?;
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.set_write_timeout(Some(READ_TIMEOUT))?;
        Ok(stream)
    }
    #[cfg(windows)]
    {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no Discord IPC on this platform",
        ))
    }
}

pub fn write_frame(stream: &mut Stream, opcode: u32, payload: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(payload).map_err(std::io::Error::other)?;
    if body.len() > 64 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "payload larger than Discord's 64 KiB frame limit",
        ));
    }
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    stream.write_all(&frame)?;
    stream.flush()
}

pub fn read_frame(stream: &mut Stream) -> std::io::Result<(u32, Value)> {
    let mut header = [0u8; 8];
    stream.read_exact(&mut header)?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > 512 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body).map_err(std::io::Error::other)?;
    Ok((opcode, value))
}

/// A nonce Discord echoes back; it only has to be unique per request.
pub fn nonce() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}-{:x}", std::process::id(), nanos)
}

pub struct DiscordIpc {
    application_id: String,
    /// Set by `at`; when empty the client searches `candidates()`.
    path: Option<PathBuf>,
    stream: Option<Stream>,
}

impl DiscordIpc {
    pub fn new(application_id: impl Into<String>) -> Self {
        DiscordIpc {
            application_id: application_id.into(),
            path: None,
            stream: None,
        }
    }

    /// Connect to one specific socket, which is what the tests do.
    pub fn at(application_id: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        DiscordIpc {
            application_id: application_id.into(),
            path: Some(path.into()),
            stream: None,
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        match &self.path {
            Some(path) => vec![path.clone()],
            None => candidates(),
        }
    }

    fn open_connection(&mut self) -> Result<(), PresenceError> {
        if self.stream.is_some() {
            return Ok(());
        }
        let mut last: Option<std::io::Error> = None;
        for path in self.paths() {
            match open(&path) {
                Ok(mut stream) => {
                    write_frame(
                        &mut stream,
                        OP_HANDSHAKE,
                        &json!({ "v": 1, "client_id": self.application_id }),
                    )?;
                    match read_frame(&mut stream) {
                        Ok((_, reply))
                            if reply.get("evt").and_then(Value::as_str) == Some("ERROR") =>
                        {
                            let message = reply["data"]["message"]
                                .as_str()
                                .unwrap_or("handshake rejected")
                                .to_string();
                            return Err(PresenceError::Protocol(message));
                        }
                        // A timeout here still leaves a usable socket.
                        Ok(_) => {}
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                || error.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(error) => return Err(PresenceError::Io(error)),
                    }
                    self.stream = Some(stream);
                    return Ok(());
                }
                Err(error) => last = Some(error),
            }
        }
        Err(PresenceError::NotRunning(
            last.map(|error| error.to_string())
                .unwrap_or_else(|| "no discord-ipc socket found".to_string()),
        ))
    }

    fn send(&mut self, command: &str, args: Option<Value>) -> Result<(), PresenceError> {
        self.open_connection()?;
        let mut payload = json!({ "cmd": command, "nonce": nonce() });
        if let Some(args) = args {
            payload["args"] = args;
        }
        let Some(stream) = self.stream.as_mut() else {
            return Err(PresenceError::Closed);
        };
        if let Err(error) = write_frame(stream, OP_FRAME, &payload) {
            // Discord restarted: drop the socket so the next call reconnects.
            self.stream = None;
            return Err(PresenceError::Io(error));
        }
        match read_frame(stream) {
            Ok((_, reply)) => {
                if reply.get("evt").and_then(Value::as_str) == Some("ERROR") {
                    let message = reply["data"]["message"]
                        .as_str()
                        .unwrap_or("Discord rejected the activity")
                        .to_string();
                    return Err(PresenceError::Protocol(message));
                }
                Ok(())
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(())
            }
            Err(error) => {
                self.stream = None;
                Err(PresenceError::Io(error))
            }
        }
    }
}

impl PresenceTransport for DiscordIpc {
    fn connect(&mut self) -> Result<(), PresenceError> {
        self.open_connection()
    }

    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
        self.send(
            "SET_ACTIVITY",
            Some(json!({
                "pid": std::process::id(),
                "activity": activity.to_payload(),
            })),
        )
    }

    fn clear_activity(&mut self) -> Result<(), PresenceError> {
        self.send(
            "SET_ACTIVITY",
            Some(json!({ "pid": std::process::id(), "activity": Value::Null })),
        )
    }

    fn disconnect(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            let _ = write_frame(&mut stream, OP_CLOSE, &json!({}));
        }
    }

    fn connected(&self) -> bool {
        self.stream.is_some()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc::{channel, Receiver};

    /// A stand-in for the Discord client: same framing, scripted replies, and
    /// it hands back every command it received.
    struct FakeDiscord {
        dir: PathBuf,
        path: PathBuf,
        frames: Receiver<Value>,
    }

    impl FakeDiscord {
        fn start(replies: Vec<Value>) -> Self {
            let dir = std::env::temp_dir().join(format!("ascode-ipc-{}", nonce()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("discord-ipc-0");
            let listener = UnixListener::bind(&path).unwrap();
            let (sender, frames) = channel();
            std::thread::spawn(move || {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let (opcode, hello) = read_frame(&mut stream).expect("handshake");
                assert_eq!(opcode, OP_HANDSHAKE);
                sender.send(hello).ok();
                write_frame(&mut stream, OP_FRAME, &json!({ "cmd": 0, "evt": null })).unwrap();
                for reply in replies {
                    let Ok((opcode, frame)) = read_frame(&mut stream) else {
                        return;
                    };
                    assert_eq!(opcode, OP_FRAME);
                    sender.send(frame).ok();
                    write_frame(&mut stream, OP_FRAME, &reply).unwrap();
                }
            });
            FakeDiscord { dir, path, frames }
        }

        fn next(&self) -> Value {
            self.frames
                .recv_timeout(std::time::Duration::from_secs(3))
                .expect("a frame from the client")
        }
    }

    impl Drop for FakeDiscord {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn handshake_then_set_activity() {
        let fake = FakeDiscord::start(vec![json!({ "cmd": "SET_ACTIVITY", "evt": null })]);
        let mut ipc = DiscordIpc::at("123456789", &fake.path);
        ipc.connect().expect("connect");
        assert!(ipc.connected());

        let hello = fake.next();
        assert_eq!(hello["v"], 1);
        assert_eq!(hello["client_id"], "123456789");

        let mut snapshot =
            crate::model::PresenceSnapshot::new(crate::model::ActivityState::Active, 1_700_000_000);
        snapshot.file_name = Some("main.rs".into());
        snapshot.language_id = Some("rust".into());
        let config =
            crate::model::PresenceConfig::from_settings(&ascode_config::Settings::defaults());
        let activity = crate::formatter::build(&snapshot, &config).unwrap();
        ipc.set_activity(&activity).expect("set activity");

        let frame = fake.next();
        assert_eq!(frame["cmd"], "SET_ACTIVITY");
        assert_eq!(frame["args"]["activity"]["details"], "Editing main.rs");
        assert_eq!(
            frame["args"]["activity"]["assets"]["large_image"],
            "lang_rust"
        );
        assert!(frame["nonce"].as_str().unwrap().len() > 3);
    }

    #[test]
    fn clear_sends_a_null_activity() {
        let fake = FakeDiscord::start(vec![json!({ "evt": null })]);
        let mut ipc = DiscordIpc::at("1", &fake.path);
        ipc.connect().unwrap();
        let _ = fake.next();
        ipc.clear_activity().expect("clear");
        let frame = fake.next();
        assert!(frame["args"]["activity"].is_null());
    }

    #[test]
    fn a_rejected_handshake_is_reported() {
        let dir = std::env::temp_dir().join(format!("ascode-ipc-bad-{}", nonce()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discord-ipc-0");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = read_frame(&mut stream);
            let _ = write_frame(
                &mut stream,
                OP_FRAME,
                &json!({ "evt": "ERROR", "data": { "message": "invalid client id" } }),
            );
        });
        let mut ipc = DiscordIpc::at("0", &path);
        let error = ipc.connect().expect_err("the handshake is rejected");
        assert!(format!("{error}").contains("invalid client id"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_socket_says_discord_is_not_running() {
        let mut ipc = DiscordIpc::at("1", "/nonexistent/discord-ipc-0");
        let error = ipc.connect().expect_err("nothing is listening");
        assert!(matches!(error, PresenceError::NotRunning(_)));
        assert!(!ipc.connected());
    }

    #[test]
    fn frames_round_trip_through_the_wire_format() {
        let (mut left, mut right) = std::os::unix::net::UnixStream::pair().unwrap();
        write_frame(&mut left, OP_PING, &json!({ "hi": 1 })).unwrap();
        let (opcode, value) = read_frame(&mut right).unwrap();
        assert_eq!(opcode, OP_PING);
        assert_eq!(value["hi"], 1);
    }

    #[test]
    fn candidate_paths_cover_the_usual_locations() {
        let paths = candidates();
        assert!(paths.iter().any(|p| p.ends_with("discord-ipc-0")));
        assert!(paths.iter().any(|p| p.ends_with("discord-ipc-9")));
    }
}
