//! The transport interface and the in-memory transport the tests drive.

use crate::model::DiscordActivity;

#[derive(Debug, thiserror::Error)]
pub enum PresenceError {
    #[error("Discord is not running: {0}")]
    NotRunning(String),
    #[error("the transport closed")]
    Closed,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("{0}")]
    Unsupported(String),
}

/// Anything that can show AsCode to Discord: the desktop IPC socket, the
/// Android bridge, or the Social SDK adapter.
pub trait PresenceTransport: Send {
    fn connect(&mut self) -> Result<(), PresenceError>;
    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError>;
    fn clear_activity(&mut self) -> Result<(), PresenceError>;
    fn disconnect(&mut self);
    /// What the status bar shows after the last call.
    fn connected(&self) -> bool;
}

/// Records calls instead of sending them. The service tests use it to check
/// debouncing, dedupe and privacy without a Discord client.
#[derive(Debug, Default)]
pub struct MockTransport {
    pub connects: usize,
    pub sent: Vec<DiscordActivity>,
    pub clears: usize,
    pub disconnects: usize,
    /// When set, every call fails with this message.
    pub fail: Option<String>,
    connected: bool,
}

impl MockTransport {
    pub fn new() -> Self {
        MockTransport::default()
    }

    pub fn failing(message: &str) -> Self {
        MockTransport {
            fail: Some(message.to_string()),
            ..MockTransport::default()
        }
    }

    fn check(&self) -> Result<(), PresenceError> {
        match &self.fail {
            Some(message) => Err(PresenceError::NotRunning(message.clone())),
            None => Ok(()),
        }
    }
}

impl PresenceTransport for MockTransport {
    fn connect(&mut self) -> Result<(), PresenceError> {
        self.connects += 1;
        self.check()?;
        self.connected = true;
        Ok(())
    }

    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
        self.check()?;
        self.sent.push(activity.clone());
        Ok(())
    }

    fn clear_activity(&mut self) -> Result<(), PresenceError> {
        self.check()?;
        self.clears += 1;
        Ok(())
    }

    fn disconnect(&mut self) {
        self.disconnects += 1;
        self.connected = false;
    }

    fn connected(&self) -> bool {
        self.connected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PresenceSnapshot;

    fn activity() -> DiscordActivity {
        crate::formatter::build(
            &PresenceSnapshot::new(crate::model::ActivityState::Active, 1),
            &crate::model::PresenceConfig::from_settings(&ascode_config::Settings::defaults()),
        )
        .unwrap()
    }

    #[test]
    fn the_mock_records_and_can_fail() {
        let mut mock = MockTransport::new();
        mock.connect().unwrap();
        mock.set_activity(&activity()).unwrap();
        mock.clear_activity().unwrap();
        assert_eq!(mock.connects, 1);
        assert_eq!(mock.sent.len(), 1);
        assert_eq!(mock.clears, 1);
        assert!(mock.connected());

        let mut broken = MockTransport::failing("no discord");
        assert!(broken.connect().is_err());
        assert!(!broken.connected());
    }
}
