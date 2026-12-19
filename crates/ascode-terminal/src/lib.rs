//! PTY-backed terminal sessions and the VT screen that renders them, shared by
//! desktop and Android (both Unix).
//!
//! Three layers: [`Session`] owns the pty, [`parser`] turns bytes into actions,
//! and [`Grid`] holds the cells those actions produce. [`Terminal`] ties the
//! last two together and collects the replies an application expects.

mod emulator;
mod grid;
mod parser;

pub use emulator::{MarkerFilter, Terminal};
pub use grid::{
    char_width, Attrs, Cell, Charset, Color, Cursor, CursorStyle, Grid, Modes, Pen, Row, Run, Width,
};
pub use parser::{Action, Csi, Esc, Params, Parser};

use std::ffi::CString;
use std::io::{Read, Write};
use std::os::unix::io::{FromRawFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("failed to open pty: {0}")]
    Pty(String),
    #[error("failed to spawn shell: {0}")]
    Spawn(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("session already closed")]
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

impl Default for PtySize {
    fn default() -> Self {
        PtySize { rows: 24, cols: 80 }
    }
}

/// A running shell attached to a pseudo-terminal.
pub struct Session {
    master: std::fs::File,
    pid: libc::pid_t,
    closed: Arc<AtomicBool>,
}

/// Set an environment variable in the forked child. Failures are ignored: the
/// shell still runs with whatever the parent had.
fn set_env(key: &str, value: &str) {
    let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value)) else {
        return;
    };
    unsafe {
        libc::setenv(key.as_ptr(), value.as_ptr(), 1);
    }
}

impl Session {
    /// Spawn `shell` (defaults to `$SHELL` or `/bin/sh`) in a new PTY.
    pub fn spawn(
        shell: Option<&str>,
        size: PtySize,
        cwd: Option<&str>,
    ) -> Result<Self, TerminalError> {
        let shell = shell
            .map(|s| s.to_string())
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(|| "/bin/sh".to_string());
        let mut master_fd: RawFd = -1;
        #[allow(clippy::unnecessary_mut_passed)]
        let winsize = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pid = unsafe {
            libc::forkpty(
                &mut master_fd,
                std::ptr::null_mut(),
                std::ptr::null(),
                &winsize,
            )
        };
        if pid < 0 {
            return Err(TerminalError::Pty(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        if pid == 0 {
            // Child: exec the shell. Use `_exit` on failure so no destructors run.
            if let Some(dir) = cwd {
                if let Ok(c) = CString::new(dir) {
                    unsafe { libc::chdir(c.as_ptr()) };
                }
            }
            // Programs pick their escape sequences from TERM; a pty without it
            // makes curses applications fall back to dumb-terminal output.
            let term = std::env::var("TERM").unwrap_or_default();
            if term.is_empty() || term == "dumb" {
                set_env("TERM", "xterm-256color");
            }
            if std::env::var("COLORTERM")
                .map(|value| value.is_empty())
                .unwrap_or(true)
            {
                set_env("COLORTERM", "truecolor");
            }
            let name =
                CString::new(shell.clone()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
            let arg0 = name.clone();
            let args = [arg0.as_ptr(), std::ptr::null()];
            unsafe {
                libc::execvp(name.as_ptr(), args.as_ptr());
                libc::_exit(127);
            }
        }
        // Parent: make the master non-blocking so reads can be polled.
        unsafe {
            let flags = libc::fcntl(master_fd, libc::F_GETFL);
            libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let master = unsafe { std::fs::File::from_raw_fd(master_fd) };
        Ok(Session {
            master,
            pid,
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Write bytes (keystrokes) to the shell.
    pub fn write(&mut self, bytes: &[u8]) -> Result<(), TerminalError> {
        if self.is_closed() {
            return Err(TerminalError::Closed);
        }
        self.master.write_all(bytes)?;
        Ok(())
    }

    /// Write a command line followed by Enter.
    pub fn send_line(&mut self, line: &str) -> Result<(), TerminalError> {
        self.write(line.as_bytes())?;
        self.write(b"\r")
    }

    /// Non-blocking read of whatever output is available.
    pub fn read_available(&mut self) -> Result<Vec<u8>, TerminalError> {
        if self.is_closed() {
            return Err(TerminalError::Closed);
        }
        let mut buffer = vec![0u8; 8192];
        match self.master.read(&mut buffer) {
            Ok(0) => {
                self.closed.store(true, Ordering::Relaxed);
                Ok(Vec::new())
            }
            Ok(n) => {
                buffer.truncate(n);
                Ok(buffer)
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(Vec::new()),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                self.closed.store(true, Ordering::Relaxed);
                Ok(Vec::new())
            }
            Err(e) => Err(TerminalError::Io(e)),
        }
    }

    pub fn resize(&mut self, size: PtySize) -> Result<(), TerminalError> {
        let winsize = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe {
            libc::ioctl(
                std::os::unix::io::AsRawFd::as_raw_fd(&self.master),
                libc::TIOCSWINSZ,
                &winsize,
            )
        };
        if rc != 0 {
            return Err(TerminalError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    pub fn kill(&mut self) {
        unsafe {
            libc::kill(self.pid, libc::SIGHUP);
        }
        self.closed.store(true, Ordering::Relaxed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.is_closed() {
            unsafe {
                libc::kill(self.pid, libc::SIGHUP);
                let mut status = 0;
                libc::waitpid(self.pid, &mut status, libc::WNOHANG);
            }
        }
    }
}

/// Turns raw pty output into text for the terminal view.
///
/// The view is plain text, so escape sequences are dropped rather than
/// interpreted: colours, cursor moves, bracketed paste, and the
/// `###PS1JSON###` report that shell integration prints before each prompt.
/// State is kept between calls because a sequence can be split across reads.
#[derive(Default)]
pub struct AnsiFilter {
    state: FilterState,
    marker: Vec<u8>,
    json: Vec<u8>,
    at_line_start: bool,
    after_json: bool,
    pending: Vec<u8>,
}

#[derive(Default, PartialEq)]
enum FilterState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
    /// Inside a `###PS1JSON###` block, which is dropped.
    Json,
}

const JSON_START: &[u8] = b"###PS1JSON###";
const JSON_END: &[u8] = b"###PS1END###";
const JSON_LIMIT: usize = 8 * 1024;

impl AnsiFilter {
    /// Filter one read. Returns the text to append to the view.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut kept = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            if !self.step(byte, &mut kept) {
                continue;
            }
        }
        self.decode(kept)
    }

    /// Runs one byte through the escape and marker filters. Returns false when
    /// the byte was swallowed.
    fn step(&mut self, byte: u8, kept: &mut Vec<u8>) -> bool {
        match self.state {
            FilterState::Ground => {}
            FilterState::Escape => {
                self.state = match byte {
                    b'[' => FilterState::Csi,
                    b']' | b'P' | b'^' | b'_' => FilterState::Osc,
                    _ => FilterState::Ground,
                };
                return false;
            }
            FilterState::Csi => {
                if (0x40..=0x7e).contains(&byte) {
                    self.state = FilterState::Ground;
                }
                return false;
            }
            FilterState::Osc => {
                self.state = match byte {
                    0x07 => FilterState::Ground,
                    0x1b => FilterState::OscEscape,
                    _ => FilterState::Osc,
                };
                return false;
            }
            FilterState::OscEscape => {
                self.state = if byte == b'\\' {
                    FilterState::Ground
                } else {
                    FilterState::Osc
                };
                return false;
            }
            FilterState::Json => {
                self.json.push(byte);
                if self.json.ends_with(JSON_END) || self.json.len() > JSON_LIMIT {
                    self.state = FilterState::Ground;
                    self.json.clear();
                    self.after_json = true;
                }
                return false;
            }
        }

        if byte == 0x1b {
            self.state = FilterState::Escape;
            return false;
        }
        if !self.marker.is_empty() || (self.at_line_start && byte == b'#') {
            self.marker.push(byte);
            if JSON_START.starts_with(&self.marker) {
                if self.marker == JSON_START {
                    self.marker.clear();
                    self.state = FilterState::Json;
                    if kept.last() == Some(&b'\n') {
                        kept.pop();
                    }
                }
                return false;
            }
            kept.extend_from_slice(&self.marker);
            self.marker.clear();
            self.at_line_start = false;
            return true;
        }
        if self.after_json {
            if byte == b'\n' || byte == b'\r' {
                self.at_line_start = true;
                return false;
            }
            self.after_json = false;
        }
        if byte == b'\n' {
            self.at_line_start = true;
            kept.push(b'\n');
            return true;
        }
        if byte == b'\r' {
            return false;
        }
        self.at_line_start = false;
        kept.push(byte);
        true
    }

    fn decode(&mut self, kept: Vec<u8>) -> String {
        self.pending.extend_from_slice(&kept);
        let valid = match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                let text = text.to_string();
                self.pending.clear();
                return text;
            }
            Err(error) => error.valid_up_to(),
        };
        let text = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
        self.pending.drain(..valid);
        text
    }
}

/// Strip ANSI escape sequences, for tests and simple terminal views.
pub fn strip_ansi(input: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < input.len() {
        if input[i] == 0x1b {
            i += 1;
            if i < input.len() && input[i] == b'[' {
                i += 1;
                while i < input.len() && !(0x40..=0x7e).contains(&input[i]) {
                    i += 1;
                }
                i += 1;
            } else if i < input.len() {
                i += 1;
            }
            continue;
        }
        out.push(input[i] as char);
        i += 1;
    }
    out
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    #[test]
    fn shell_integration_reports_are_dropped() {
        let mut filter = AnsiFilter::default();
        let text = filter.push(b"\x1b]633;C\x07hello\x1b]633;D;0\x07\r\n");
        assert_eq!(text, "hello\n");
    }

    #[test]
    fn the_ps1json_block_is_dropped_but_the_prompt_survives() {
        let mut filter = AnsiFilter::default();
        let raw = b"\x1b[?2004h\r\n###PS1JSON###\r\n{\r\n  \"pid\": \"\",\r\n  \"exit_code\": \"0\"\r\n}\r\n###PS1END###\r\n$ ";
        assert_eq!(filter.push(raw), "$ ");
    }

    #[test]
    fn a_hash_line_that_is_not_a_marker_is_kept() {
        let mut filter = AnsiFilter::default();
        assert_eq!(filter.push(b"# note\n"), "# note\n");
        assert_eq!(filter.push(b"## another\n"), "## another\n");
    }

    #[test]
    fn a_sequence_split_across_reads_is_still_dropped() {
        let mut filter = AnsiFilter::default();
        assert_eq!(filter.push(b"\x1b]63"), "");
        assert_eq!(filter.push(b"3;C\x07ok"), "ok");
    }

    #[test]
    fn colours_are_dropped_and_utf8_survives() {
        let mut filter = AnsiFilter::default();
        let text = filter.push("\x1b[1;32mgreen\x1b[0m héllo\n".as_bytes());
        assert_eq!(text, "green héllo\n");
    }

    #[test]
    fn a_partial_utf8_character_is_held_back() {
        let mut filter = AnsiFilter::default();
        assert_eq!(filter.push(b"caf\xc3"), "caf");
        assert_eq!(filter.push(b"\xa9"), "é");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn read_until(session: &mut Session, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        let mut collected = Vec::new();
        while start.elapsed() < timeout {
            collected.extend(session.read_available().unwrap());
            let text = strip_ansi(&collected);
            if text.contains(needle) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        strip_ansi(&collected)
    }

    #[test]
    fn shell_echoes_output_through_pty() {
        let mut session = Session::spawn(Some("/bin/sh"), PtySize::default(), None).unwrap();
        session.write(b"echo ascode-pty-ok\r").unwrap();
        let output = read_until(&mut session, "ascode-pty-ok", Duration::from_secs(5));
        assert!(output.contains("ascode-pty-ok"), "output was {output:?}");
        session.kill();
    }

    #[test]
    fn ansi_sequences_are_stripped() {
        let raw = b"\x1b[1;32mgreen\x1b[0m plain";
        assert_eq!(strip_ansi(raw), "green plain");
    }

    #[test]
    fn resize_does_not_error() {
        let mut session = Session::spawn(Some("/bin/sh"), PtySize::default(), None).unwrap();
        session
            .resize(PtySize {
                rows: 40,
                cols: 120,
            })
            .unwrap();
        session.kill();
    }
}
