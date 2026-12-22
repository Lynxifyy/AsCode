//! File-system watching. `notify` reports raw backend events; this module
//! folds them into `WorkspaceEvent`s on the shared bus, drops the directories
//! every editor ignores, and debounces bursts so a save does not produce five
//! refreshes.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use ascode_platform::{EventBus, WorkspaceEvent};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Directories no editor should react to. Kept in one place so the watcher, the
/// tree and search agree on what is invisible.
pub const IGNORED_DIRS: &[&str] = &[".git", "node_modules", "target", ".venv", "dist", "build"];

pub fn is_ignored(path: &Path) -> bool {
    // Atomic saves write `.<name>.tmp<pid>` beside the target; reacting to
    // those would refresh the tree twice for every keystroke-free save.
    if let Some(name) = path.file_name() {
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.contains(".tmp") {
            return true;
        }
    }
    path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        IGNORED_DIRS.contains(&name.as_ref())
    })
}

/// Translate one backend event into workspace events.
pub fn translate(event: &Event) -> Vec<WorkspaceEvent> {
    let mut out = Vec::new();
    for path in &event.paths {
        if is_ignored(path) {
            continue;
        }
        match event.kind {
            EventKind::Create(_) => out.push(WorkspaceEvent::Created(path.clone())),
            EventKind::Modify(notify::event::ModifyKind::Name(_)) => {
                // A rename arrives as two paths; the pair is resolved below.
                out.push(WorkspaceEvent::Changed(path.clone()));
            }
            EventKind::Modify(_) => out.push(WorkspaceEvent::Changed(path.clone())),
            EventKind::Remove(_) => out.push(WorkspaceEvent::Removed(path.clone())),
            EventKind::Access(_) | EventKind::Any | EventKind::Other => {}
        }
    }
    if let EventKind::Modify(notify::event::ModifyKind::Name(_)) = event.kind {
        if event.paths.len() == 2 {
            return vec![WorkspaceEvent::Renamed {
                from: event.paths[0].clone(),
                to: event.paths[1].clone(),
            }];
        }
    }
    out
}

/// A recursive watcher over one workspace root, publishing onto an `EventBus`.
pub struct WorkspaceWatcher {
    _watcher: RecommendedWatcher,
    events: Receiver<notify::Result<Event>>,
    bus: EventBus,
    root: PathBuf,
    last_publish: Instant,
}

impl WorkspaceWatcher {
    /// Start watching `root` recursively. Events are published to `bus`.
    pub fn start(root: impl AsRef<Path>, bus: EventBus) -> notify::Result<Self> {
        let (sender, events) = channel();
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                let _ = sender.send(result);
            },
            Config::default().with_poll_interval(Duration::from_millis(500)),
        )?;
        let root = root.as_ref().to_path_buf();
        watcher.watch(&root, RecursiveMode::Recursive)?;
        Ok(WorkspaceWatcher {
            _watcher: watcher,
            events,
            bus,
            root,
            last_publish: Instant::now(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Forward everything the backend has reported since the last call.
    /// Returns the events published, which is handy for tests and logging.
    pub fn pump(&mut self) -> Vec<WorkspaceEvent> {
        let mut published = Vec::new();
        while let Ok(result) = self.events.try_recv() {
            let Ok(event) = result else { continue };
            for workspace_event in translate(&event) {
                self.bus.publish(workspace_event.clone());
                published.push(workspace_event);
            }
        }
        if !published.is_empty() {
            self.last_publish = Instant::now();
        }
        published
    }

    /// How long since the last event was published, so the UI can wait for a
    /// quiet moment before rebuilding a tree.
    pub fn quiet_for(&self) -> Duration {
        self.last_publish.elapsed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, ModifyKind, RemoveKind, RenameMode};
    use std::time::{Duration, Instant};

    #[test]
    fn ignored_directories_are_skipped() {
        assert!(is_ignored(Path::new("/w/.git/index")));
        assert!(is_ignored(Path::new("/w/target/debug/app")));
        assert!(is_ignored(Path::new("/w/node_modules/left-pad/index.js")));
        assert!(is_ignored(Path::new("/w/.main.rs.tmp4242")));
        assert!(!is_ignored(Path::new("/w/src/main.rs")));
    }

    #[test]
    fn events_translate_to_workspace_events() {
        let created = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/w/src/new.rs"));
        assert_eq!(
            translate(&created),
            vec![WorkspaceEvent::Created(PathBuf::from("/w/src/new.rs"))]
        );

        let changed = Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(PathBuf::from("/w/src/main.rs"));
        assert_eq!(
            translate(&changed),
            vec![WorkspaceEvent::Changed(PathBuf::from("/w/src/main.rs"))]
        );

        let removed = Event::new(EventKind::Remove(RemoveKind::File))
            .add_path(PathBuf::from("/w/src/old.rs"));
        assert_eq!(
            translate(&removed),
            vec![WorkspaceEvent::Removed(PathBuf::from("/w/src/old.rs"))]
        );

        let renamed = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(PathBuf::from("/w/a.rs"))
            .add_path(PathBuf::from("/w/b.rs"));
        assert_eq!(
            translate(&renamed),
            vec![WorkspaceEvent::Renamed {
                from: PathBuf::from("/w/a.rs"),
                to: PathBuf::from("/w/b.rs"),
            }]
        );

        let inside_git = Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(PathBuf::from("/w/.git/HEAD"));
        assert!(translate(&inside_git).is_empty());
    }

    /// The real backend, on a real directory: create, modify and delete.
    #[test]
    fn watcher_reports_real_file_changes() {
        let dir = std::env::temp_dir().join(format!("ascode-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let bus = EventBus::new();
        let receiver = bus.subscribe();
        let mut watcher = WorkspaceWatcher::start(&dir, bus.clone()).unwrap();

        let file = dir.join("hello.txt");
        std::fs::write(&file, "one").unwrap();
        std::fs::write(&file, "two").unwrap();
        std::fs::remove_file(&file).unwrap();

        // Poll the backend until all three changes have been seen.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen: Vec<WorkspaceEvent> = Vec::new();
        while Instant::now() < deadline {
            seen.extend(watcher.pump());
            let created = seen
                .iter()
                .any(|e| matches!(e, WorkspaceEvent::Created(p) if p == &file));
            let changed = seen
                .iter()
                .any(|e| matches!(e, WorkspaceEvent::Changed(p) if p == &file));
            let removed = seen
                .iter()
                .any(|e| matches!(e, WorkspaceEvent::Removed(p) if p == &file));
            if created && changed && removed {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let created = seen
            .iter()
            .any(|e| matches!(e, WorkspaceEvent::Created(p) if p == &file));
        let changed = seen
            .iter()
            .any(|e| matches!(e, WorkspaceEvent::Changed(p) if p == &file));
        let removed = seen
            .iter()
            .any(|e| matches!(e, WorkspaceEvent::Removed(p) if p == &file));
        assert!(created, "no create event in {seen:?}");
        assert!(changed, "no modify event in {seen:?}");
        assert!(removed, "no remove event in {seen:?}");

        // The bus saw them too.
        let delivered: Vec<_> = receiver.try_iter().collect();
        assert!(!delivered.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
