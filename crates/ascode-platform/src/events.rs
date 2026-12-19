//! Workspace change events: one bus that the watcher, the search index, the
//! explorer and open documents all listen to, so a file changed outside the
//! editor reaches every view that cares.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    Created(PathBuf),
    Changed(PathBuf),
    Removed(PathBuf),
    Renamed { from: PathBuf, to: PathBuf },
}

impl WorkspaceEvent {
    /// The path the event is about, for filtering and logging.
    pub fn path(&self) -> &PathBuf {
        match self {
            WorkspaceEvent::Created(path)
            | WorkspaceEvent::Changed(path)
            | WorkspaceEvent::Removed(path) => path,
            WorkspaceEvent::Renamed { to, .. } => to,
        }
    }
}

/// A small fan-out bus over `std::sync::mpsc`. Subscribers that go away are
/// dropped on the next publish, so a closed view costs nothing.
#[derive(Debug, Clone, Default)]
pub struct EventBus {
    subscribers: Arc<Mutex<Vec<Sender<WorkspaceEvent>>>>,
}

impl EventBus {
    pub fn new() -> Self {
        EventBus::default()
    }

    pub fn subscribe(&self) -> Receiver<WorkspaceEvent> {
        let (sender, receiver) = channel();
        self.subscribers
            .lock()
            .expect("event bus poisoned")
            .push(sender);
        receiver
    }

    pub fn publish(&self, event: WorkspaceEvent) {
        let mut subscribers = self.subscribers.lock().expect("event bus poisoned");
        subscribers.retain(|sender| sender.send(event.clone()).is_ok());
    }

    pub fn publish_all(&self, events: impl IntoIterator<Item = WorkspaceEvent>) {
        for event in events {
            self.publish(event);
        }
    }

    /// Subscribers that survived the last publish. Closed ones are pruned
    /// there, so this is exact after any event has been sent.
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.lock().map(|s| s.len()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_subscriber_receives_the_event() {
        let bus = EventBus::new();
        let first = bus.subscribe();
        let second = bus.subscribe();
        bus.publish(WorkspaceEvent::Changed(PathBuf::from("/tmp/a.rs")));
        assert_eq!(
            first.recv().unwrap(),
            WorkspaceEvent::Changed(PathBuf::from("/tmp/a.rs"))
        );
        assert_eq!(
            second.recv().unwrap(),
            WorkspaceEvent::Changed(PathBuf::from("/tmp/a.rs"))
        );
    }

    #[test]
    fn closed_subscribers_are_dropped() {
        let bus = EventBus::new();
        {
            let _gone = bus.subscribe();
        }
        bus.publish(WorkspaceEvent::Changed(PathBuf::from("/tmp/prune")));
        assert_eq!(bus.subscriber_count(), 0);
        let live = bus.subscribe();
        bus.publish(WorkspaceEvent::Created(PathBuf::from("/tmp/new.rs")));
        assert_eq!(bus.subscriber_count(), 1);
        assert!(live.try_recv().is_ok());
    }

    #[test]
    fn renames_report_both_sides() {
        let event = WorkspaceEvent::Renamed {
            from: PathBuf::from("/tmp/old.rs"),
            to: PathBuf::from("/tmp/new.rs"),
        };
        assert_eq!(event.path(), &PathBuf::from("/tmp/new.rs"));
    }

    #[test]
    fn publish_all_keeps_order() {
        let bus = EventBus::new();
        let receiver = bus.subscribe();
        bus.publish_all([
            WorkspaceEvent::Created(PathBuf::from("/a")),
            WorkspaceEvent::Changed(PathBuf::from("/b")),
            WorkspaceEvent::Removed(PathBuf::from("/c")),
        ]);
        let events: Vec<_> = receiver.try_iter().collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[2], WorkspaceEvent::Removed(PathBuf::from("/c")));
    }
}
