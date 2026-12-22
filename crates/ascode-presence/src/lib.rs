//! Discord Rich Presence for AsCode.
//!
//! The crate is deliberately split so every rule is testable without Discord,
//! a window or a network:
//!
//! * [`model`] — the snapshot the workbench describes and the activity Discord
//!   accepts, plus the config parsed from `settings.json` and the privacy rules.
//! * [`formatter`] — snapshot to activity, including the exact strings.
//! * [`service`] — dedupe, the fifteen-second rate limit, idle and the
//!   background grace window.
//! * [`transport`] — the trait, plus a mock the tests record into.
//! * [`ipc`] — the desktop socket client (`discord-ipc-*`).
//! * [`bridge`] — one-JSON-line TCP relay, for Android and for hosts where the
//!   editor runs somewhere other than the Discord client.
//! * [`sdk`] — the optional Discord Social SDK adapter, resolved at run time.
//! * [`worker`] — the thread that owns the transport, so the UI never blocks.
//!
//! ```no_run
//! use ascode_presence::{worker, PresenceConfig, PresenceSnapshot, ActivityState};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let settings = ascode_config::Settings::from_file("settings.json")?;
//! let config = PresenceConfig::from_settings(&settings);
//! let handle = worker::spawn(config);
//! handle.snapshot(PresenceSnapshot::new(ActivityState::Active, 0));
//! # Ok(())
//! # }
//! ```

pub mod bridge;
pub mod formatter;
pub mod ipc;
pub mod model;
pub mod sdk;
pub mod service;
pub mod transport;
pub mod worker;

pub use model::{
    ActivityState, DiscordActivity, PresenceConfig, PresenceSnapshot, TransportChoice, MAX_TEXT,
    MIN_INTERVAL_SECS,
};
pub use service::{Outcome, Service, Status};
pub use transport::{MockTransport, PresenceError, PresenceTransport};
pub use worker::{slot_for, Handle, Slot};

/// Turn a workspace-relative file name and language into the activity the
/// status bar describes, without touching a transport. Used by the CLI.
pub fn describe(snapshot: &PresenceSnapshot, config: &PresenceConfig) -> Option<DiscordActivity> {
    formatter::build(snapshot, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_auto_transport_matches_the_platform() {
        let mut settings = ascode_config::Settings::defaults();
        settings.set("discord.applicationId", "1".into());
        let config = PresenceConfig::from_settings(&settings);
        let slot = slot_for(&config);
        if cfg!(target_os = "android") {
            assert!(matches!(slot, Slot::Bridge(_)));
        } else {
            assert!(matches!(slot, Slot::Ipc(_)));
        }
    }

    #[test]
    fn an_explicit_transport_wins() {
        let mut settings = ascode_config::Settings::defaults();
        settings.set("discord.applicationId", "1".into());
        settings.set("discord.transport", "bridge".into());
        settings.set("discord.bridgeAddress", "10.0.0.5:7000".into());
        let config = PresenceConfig::from_settings(&settings);
        assert!(config.bridge_address.ends_with(":7000"));
        assert!(matches!(slot_for(&config), Slot::Bridge(_)));
    }
}
