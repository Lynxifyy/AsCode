//! Deciding *when* to talk to Discord: dedupe, rate limit, idle and the
//! background grace window.

use crate::formatter;
use crate::model::{
    ActivityState, DiscordActivity, PresenceConfig, PresenceSnapshot, MIN_INTERVAL_SECS,
};
use crate::transport::{PresenceError, PresenceTransport};

/// Seconds to wait after a failed call before trying again.
const RETRY_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// No application id, the toggle is off, or the user paused it.
    NotConfigured,
    /// Nothing changed, or a change landed inside the rate-limit window.
    Skipped,
    Sent,
    Cleared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub enabled: bool,
    pub paused: bool,
    pub connected: bool,
    pub error: Option<String>,
    /// The last thing Discord was told, for the status bar tooltip.
    pub detail: Option<String>,
}

pub struct Service<T: PresenceTransport> {
    config: PresenceConfig,
    transport: T,
    paused: bool,
    last_sent: Option<DiscordActivity>,
    last_sent_at: Option<u64>,
    last_kind: Option<(ActivityState, Option<String>)>,
    backgrounded_since: Option<u64>,
    cleared: bool,
    retry_at: Option<u64>,
    error: Option<String>,
}

impl<T: PresenceTransport> Service<T> {
    pub fn new(config: PresenceConfig, transport: T) -> Self {
        Service {
            config,
            transport,
            paused: false,
            last_sent: None,
            last_sent_at: None,
            last_kind: None,
            backgrounded_since: None,
            cleared: false,
            retry_at: None,
            error: None,
        }
    }

    pub fn config(&self) -> &PresenceConfig {
        &self.config
    }

    /// Applying new settings clears whatever Discord shows, so a disabled
    /// presence cannot leave a stale activity behind.
    pub fn set_config(&mut self, config: PresenceConfig) {
        if config != self.config {
            self.config = config;
            self.last_sent = None;
            self.last_sent_at = None;
            self.last_kind = None;
            self.cleared = false;
            self.retry_at = None;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused != self.paused {
            self.paused = paused;
            self.cleared = false;
            self.last_sent = None;
            self.last_kind = None;
        }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Drop the socket. The next send reconnects.
    pub fn disconnect(&mut self) {
        self.transport.disconnect();
    }

    /// Leaving the app: clear what Discord shows and close the socket.
    pub fn shutdown(&mut self) -> Result<(), PresenceError> {
        let cleared = self.transport.clear_activity();
        self.transport.disconnect();
        cleared
    }

    pub fn status(&self) -> Status {
        Status {
            enabled: self.config.active(),
            paused: self.paused,
            connected: self.transport.connected(),
            error: self.error.clone(),
            detail: self.last_sent.as_ref().and_then(|a| a.state.clone()),
        }
    }

    fn clear(&mut self) -> Outcome {
        self.cleared = true;
        self.last_sent = None;
        self.last_kind = None;
        match self.transport.clear_activity() {
            Ok(()) => {
                self.error = None;
                Outcome::Cleared
            }
            Err(error) => {
                self.record(error);
                Outcome::Skipped
            }
        }
    }

    fn record(&mut self, error: PresenceError) {
        self.error = Some(error.to_string());
        self.retry_at = None;
    }

    /// One decision per call. `now` is Unix epoch seconds, which also makes the
    /// rate limit testable without sleeping.
    pub fn tick(&mut self, now: u64, snapshot: &PresenceSnapshot) -> Outcome {
        if !self.config.active() || self.paused {
            return if self.cleared {
                Outcome::NotConfigured
            } else {
                self.clear();
                Outcome::NotConfigured
            };
        }
        if snapshot.state == ActivityState::Backgrounded {
            let since = *self.backgrounded_since.get_or_insert(now);
            let grace = self.config.background_grace_seconds;
            if now.saturating_sub(since) >= grace {
                return if self.cleared {
                    Outcome::Skipped
                } else {
                    self.clear()
                };
            }
            return Outcome::Skipped;
        }
        self.backgrounded_since = None;
        self.cleared = false;

        let Some(activity) = formatter::build(snapshot, &self.config) else {
            return Outcome::Skipped;
        };
        if self.last_sent.as_ref() == Some(&activity) {
            return Outcome::Skipped;
        }
        if let Some(retry_at) = self.retry_at {
            if now < retry_at {
                return Outcome::Skipped;
            }
        }
        let kind = (snapshot.state, snapshot.file_path_rel.clone());
        let major = self.last_kind.as_ref() != Some(&kind);
        if !major {
            if let Some(sent_at) = self.last_sent_at {
                if now.saturating_sub(sent_at) < MIN_INTERVAL_SECS {
                    return Outcome::Skipped;
                }
            }
        }
        if let Err(error) = self.transport.connect() {
            self.record(error);
            self.retry_at = Some(now + RETRY_SECS);
            return Outcome::Skipped;
        }
        match self.transport.set_activity(&activity) {
            Ok(()) => {
                self.last_sent = Some(activity);
                self.last_sent_at = Some(now);
                self.last_kind = Some(kind);
                self.error = None;
                self.retry_at = None;
                Outcome::Sent
            }
            Err(error) => {
                self.record(error);
                self.retry_at = Some(now + RETRY_SECS);
                Outcome::Skipped
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PresenceConfig;
    use crate::transport::MockTransport;
    use ascode_config::Settings;

    fn config() -> PresenceConfig {
        let mut settings = Settings::defaults();
        settings.set("discord.applicationId", "42".into());
        PresenceConfig::from_settings(&settings)
    }

    fn snapshot(state: ActivityState, file: &str, col: u32) -> PresenceSnapshot {
        let mut snapshot = PresenceSnapshot::new(state, 1_700_000_000);
        snapshot.file_name = Some(file.to_string());
        snapshot.file_path_rel = Some(format!("src/{file}"));
        snapshot.language_id = Some("rust".into());
        snapshot.line_count = Some(10);
        snapshot.cursor_line = Some(3);
        snapshot.cursor_col = Some(col);
        snapshot.workspace_name = Some("demo".into());
        snapshot
    }

    #[test]
    fn the_first_snapshot_is_sent_and_the_second_is_deduped() {
        let mut service = Service::new(config(), MockTransport::new());
        assert_eq!(
            service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Sent
        );
        assert_eq!(
            service.tick(101, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Skipped
        );
        assert_eq!(service.transport.sent.len(), 1);
        assert!(service.status().connected);
    }

    #[test]
    fn new_movement_waits_for_the_rate_limit_but_a_file_switch_does_not() {
        let mut service = Service::new(config(), MockTransport::new());
        service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1));
        // Caret moved: same file, so it waits.
        assert_eq!(
            service.tick(105, &snapshot(ActivityState::Active, "a.rs", 5)),
            Outcome::Skipped
        );
        assert_eq!(
            service.tick(116, &snapshot(ActivityState::Active, "a.rs", 5)),
            Outcome::Sent
        );
        // Another file is a major transition and goes immediately.
        assert_eq!(
            service.tick(117, &snapshot(ActivityState::Active, "b.rs", 1)),
            Outcome::Sent
        );
        assert_eq!(service.transport.sent.len(), 3);
    }

    #[test]
    fn going_idle_is_immediate() {
        let mut service = Service::new(config(), MockTransport::new());
        service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1));
        assert_eq!(
            service.tick(101, &snapshot(ActivityState::Idle, "a.rs", 1)),
            Outcome::Sent
        );
        assert_eq!(
            service.transport.sent[1].small_image.as_deref(),
            Some("state_idle")
        );
    }

    #[test]
    fn backgrounding_waits_for_the_grace_window_then_clears_once() {
        let mut service = Service::new(config(), MockTransport::new());
        service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1));
        let away = snapshot(ActivityState::Backgrounded, "a.rs", 1);
        assert_eq!(service.tick(110, &away), Outcome::Skipped);
        assert_eq!(service.tick(169, &away), Outcome::Skipped);
        assert_eq!(service.tick(170, &away), Outcome::Cleared);
        assert_eq!(service.tick(200, &away), Outcome::Skipped);
        assert_eq!(service.transport.clears, 1);
        // Coming back re-sends immediately.
        assert_eq!(
            service.tick(210, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Sent
        );
    }

    #[test]
    fn disabling_clears_presence_once() {
        let mut service = Service::new(config(), MockTransport::new());
        service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1));
        let mut off = config();
        off.enabled = false;
        service.set_config(off);
        assert_eq!(
            service.tick(101, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::NotConfigured
        );
        assert_eq!(
            service.tick(102, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::NotConfigured
        );
        assert_eq!(service.transport.clears, 1);
        assert_eq!(service.transport.sent.len(), 1);
    }

    #[test]
    fn pausing_and_resuming_clears_and_resends() {
        let mut service = Service::new(config(), MockTransport::new());
        service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1));
        service.set_paused(true);
        assert_eq!(
            service.tick(101, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::NotConfigured
        );
        assert_eq!(service.transport.clears, 1);
        service.set_paused(false);
        assert_eq!(
            service.tick(102, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Sent
        );
        assert!(!service.status().paused);
    }

    #[test]
    fn a_failed_send_retries_after_a_backoff() {
        let mut service = Service::new(config(), MockTransport::failing("no discord"));
        assert_eq!(
            service.tick(100, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Skipped
        );
        let status = service.status();
        assert!(!status.connected);
        assert!(status.error.unwrap().contains("no discord"));
        assert_eq!(
            service.tick(102, &snapshot(ActivityState::Active, "a.rs", 1)),
            Outcome::Skipped
        );
        // The backoff has passed and the same snapshot is sent again.
        assert_eq!(service.transport_with_retry(110), Outcome::Sent);
    }

    impl Service<MockTransport> {
        /// Swap the failing transport for a working one mid-test.
        fn transport_with_retry(&mut self, now: u64) -> Outcome {
            self.transport.fail = None;
            self.tick(now, &snapshot(ActivityState::Active, "a.rs", 1))
        }
    }

    #[test]
    fn a_private_file_never_reaches_the_transport() {
        let mut service = Service::new(config(), MockTransport::new());
        let mut secret = snapshot(ActivityState::Active, ".env", 1);
        secret.file_path_rel = Some(".env".into());
        service.tick(100, &secret);
        let sent = format!("{:?}", service.transport.sent);
        assert!(!sent.contains(".env"));
        assert!(sent.contains("a private file"));
    }
}
