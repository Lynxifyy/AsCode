//! PTY-backed terminal sessions, shared by desktop and Android (both Unix).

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
        let mut winsize = libc::winsize {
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
                &mut winsize,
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
