//! The transport the settings ask for, and the background thread that owns it.
//!
//! Nothing here may block a frame: the workbench posts snapshots to this thread
//! and reads a `Status` behind a mutex.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};

use crate::bridge::BridgeClient;
use crate::ipc::DiscordIpc;
use crate::model::{DiscordActivity, PresenceConfig, PresenceSnapshot, TransportChoice};
use crate::service::{Service, Status};
use crate::transport::{PresenceError, PresenceTransport};

/// One enum so a settings change can swap IPC for the bridge without a
/// separate service type.
pub enum Slot {
    Ipc(DiscordIpc),
    Bridge(BridgeClient),
}

pub fn slot_for(config: &PresenceConfig) -> Slot {
    let choice = match config.transport {
        TransportChoice::Auto => {
            if cfg!(target_os = "android") {
                TransportChoice::Bridge
            } else {
                TransportChoice::Ipc
            }
        }
        other => other,
    };
    match choice {
        TransportChoice::Bridge => Slot::Bridge(BridgeClient::new(config.bridge_address.clone())),
        _ => Slot::Ipc(DiscordIpc::new(config.application_id.clone())),
    }
}

impl PresenceTransport for Slot {
    fn connect(&mut self) -> Result<(), PresenceError> {
        match self {
            Slot::Ipc(ipc) => ipc.connect(),
            Slot::Bridge(bridge) => bridge.connect(),
        }
    }

    fn set_activity(&mut self, activity: &DiscordActivity) -> Result<(), PresenceError> {
        match self {
            Slot::Ipc(ipc) => ipc.set_activity(activity),
            Slot::Bridge(bridge) => bridge.set_activity(activity),
        }
    }

    fn clear_activity(&mut self) -> Result<(), PresenceError> {
        match self {
            Slot::Ipc(ipc) => ipc.clear_activity(),
            Slot::Bridge(bridge) => bridge.clear_activity(),
        }
    }

    fn disconnect(&mut self) {
        match self {
            Slot::Ipc(ipc) => ipc.disconnect(),
            Slot::Bridge(bridge) => bridge.disconnect(),
        }
    }

    fn connected(&self) -> bool {
        match self {
            Slot::Ipc(ipc) => ipc.connected(),
            Slot::Bridge(bridge) => bridge.connected(),
        }
    }
}

enum Command {
    Snapshot(Box<PresenceSnapshot>),
    Config(Box<PresenceConfig>),
    Paused(bool),
    Stop,
}

/// The workbench's handle on the worker thread.
pub struct Handle {
    tx: Sender<Command>,
    status: Arc<Mutex<Status>>,
}

impl Handle {
    /// Post the editor state. Cheap: one allocation and a channel send.
    pub fn snapshot(&self, snapshot: PresenceSnapshot) {
        let _ = self.tx.send(Command::Snapshot(Box::new(snapshot)));
    }

    pub fn configure(&self, config: PresenceConfig) {
        let _ = self.tx.send(Command::Config(Box::new(config)));
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(Command::Paused(paused));
    }

    pub fn status(&self) -> Status {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or(Status {
                enabled: false,
                paused: false,
                connected: false,
                error: None,
                detail: None,
            })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Stop);
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn spawn(config: PresenceConfig) -> Handle {
    let status = Arc::new(Mutex::new(Status {
        enabled: config.active(),
        paused: false,
        connected: false,
        error: None,
        detail: None,
    }));
    let shared = Arc::clone(&status);
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("ascode-presence".into())
        .spawn(move || {
            let mut config = config;
            let mut service = Service::new(config.clone(), slot_for(&config));
            let mut latest: Option<PresenceSnapshot> = None;
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                    Ok(Command::Snapshot(snapshot)) => latest = Some(*snapshot),
                    Ok(Command::Config(next)) => {
                        let next = *next;
                        if next.transport != config.transport
                            || next.bridge_address != config.bridge_address
                            || next.application_id != config.application_id
                        {
                            service.disconnect();
                            service = Service::new(next.clone(), slot_for(&next));
                        }
                        service.set_config(next.clone());
                        config = next;
                    }
                    Ok(Command::Paused(paused)) => service.set_paused(paused),
                    Ok(Command::Stop) => {
                        let _ = service.shutdown();
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = service.shutdown();
                        break;
                    }
                }
                if let Some(snapshot) = latest.as_ref() {
                    let _ = service.tick(now(), snapshot);
                }
                if let Ok(mut slot) = shared.lock() {
                    *slot = service.status();
                }
            }
        })
        .expect("spawn the presence worker");
    Handle { tx, status }
}
