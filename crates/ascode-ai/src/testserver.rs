//! A one-shot HTTP/1.1 server for the tests.
//!
//! It is a real socket and a real request parse, so the client exercises its
//! actual network path: no mocking of `ureq`. Each entry in the script answers
//! one request, in order, and the request bodies go back over a channel.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver};
use std::thread;

pub enum Response {
    /// Server-sent events: each item is written as `data: <item>`.
    Sse(Vec<String>),
    Json(String),
    Status(u16, String),
}

pub struct TestServer {
    port: u16,
    _handle: thread::JoinHandle<()>,
}

impl TestServer {
    pub fn start(script: Vec<Response>) -> (Self, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a test port");
        let port = listener.local_addr().unwrap().port();
        let (sender, receiver) = channel();
        let handle = thread::spawn(move || {
            for response in script {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone the socket"));
                let mut content_length = 0usize;
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body).ok();
                }
                let _ = sender.send(String::from_utf8_lossy(&body).into_owned());

                let mut stream = stream;
                let write = |stream: &mut std::net::TcpStream, head: &str, body: &str| {
                    let _ = write!(
                        stream,
                        "{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.flush();
                };
                match response {
                    Response::Sse(chunks) => {
                        let mut body = String::new();
                        for chunk in chunks {
                            body.push_str(&format!("data: {chunk}\n\n"));
                        }
                        body.push_str("data: [DONE]\n\n");
                        write(
                            &mut stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                            &body,
                        );
                    }
                    Response::Json(body) => write(
                        &mut stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json",
                        &body,
                    ),
                    Response::Status(code, body) => write(
                        &mut stream,
                        &format!("HTTP/1.1 {code} Error\r\nContent-Type: application/json"),
                        &body,
                    ),
                }
            }
        });
        (
            Self {
                port,
                _handle: handle,
            },
            receiver,
        )
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}
