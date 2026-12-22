//! Wiring the editor's state into `ascode-presence`.
//!
//! The module owns three things: the snapshot described in [`View`], the idle
//! timer, and the worker handle. Tests drive it with plain data, so the
//! activity a phone would show can be checked without a window.

use std::path::Path;
use std::time::{Duration, Instant};

use ascode_config::Settings;
use ascode_presence::{ActivityState, Handle, PresenceConfig, PresenceSnapshot};

/// What the workbench knows about the active editor, without the workbench.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    pub file_name: Option<String>,
    pub file_path_rel: Option<String>,
    pub language: Option<String>,
    pub line_count: Option<usize>,
    pub cursor_line: Option<u32>,
    pub cursor_col: Option<u32>,
    pub workspace_name: Option<String>,
    pub active_line_text: Option<String>,
    pub is_dirty: bool,
}

/// Idle is measured from the last keystroke, pointer press or scroll.
pub struct State {
    handle: Option<Handle>,
    config: PresenceConfig,
    session_started_at: u64,
    last_input: Instant,
    last_post: Option<Instant>,
    paused: bool,
}

/// How often a snapshot reaches the worker. The worker itself enforces the
/// fifteen-second Discord limit; this only keeps the channel quiet.
const POST_EVERY: Duration = Duration::from_millis(1_000);

impl State {
    pub fn new(settings: &Settings) -> Self {
        let config = PresenceConfig::from_settings(settings);
        State {
            handle: start(&config),
            config,
            session_started_at: now(),
            last_input: Instant::now(),
            last_post: None,
            paused: false,
        }
    }

    /// Settings changed: rebuild the worker if the provider or transport did.
    pub fn reload(&mut self, settings: &Settings) {
        let config = PresenceConfig::from_settings(settings);
        if config == self.config {
            return;
        }
        let restart = config.application_id != self.config.application_id
            || config.transport != self.config.transport
            || config.bridge_address != self.config.bridge_address;
        self.config = config;
        if restart {
            self.handle = start(&self.config);
        } else if let Some(handle) = &self.handle {
            handle.configure(self.config.clone());
        }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn toggle_paused(&mut self) {
        self.paused = !self.paused;
        if let Some(handle) = &self.handle {
            handle.set_paused(self.paused);
        }
    }

    /// Whether presence can run at all, for the settings page.
    pub fn configured(&self) -> bool {
        self.config.active()
    }

    pub fn status(&self) -> ascode_presence::Status {
        let mut status =
            self.handle
                .as_ref()
                .map(Handle::status)
                .unwrap_or(ascode_presence::Status {
                    enabled: self.config.active(),
                    paused: self.paused,
                    connected: false,
                    error: None,
                    detail: None,
                });
        // The worker may not have seen the toggle yet; the click should react
        // in the same frame.
        status.paused = self.paused;
        status
    }

    pub fn note_input(&mut self) {
        self.last_input = Instant::now();
    }

    /// Decide the activity state. Backgrounded wins over idle: a phone that
    /// switched apps is not "idle at the keyboard".
    pub fn state_at(&self, now: Instant, focused: bool) -> ActivityState {
        if !focused {
            return ActivityState::Backgrounded;
        }
        let idle_for = now.saturating_duration_since(self.last_input);
        if idle_for >= Duration::from_secs(self.config.idle_timeout_seconds) {
            ActivityState::Idle
        } else {
            ActivityState::Active
        }
    }

    pub fn snapshot(&self, view: &View, state: ActivityState) -> PresenceSnapshot {
        PresenceSnapshot {
            state,
            file_name: view.file_name.clone(),
            file_path_rel: view.file_path_rel.clone(),
            language_id: view.language.clone(),
            line_count: view.line_count,
            cursor_line: view.cursor_line,
            cursor_col: view.cursor_col,
            workspace_name: view.workspace_name.clone(),
            active_line_text: if self.config.show_code_snippet {
                view.active_line_text.clone()
            } else {
                None
            },
            is_dirty: view.is_dirty,
            session_started_at: self.session_started_at,
        }
    }

    /// Called once a frame. Posts at most once a second.
    pub fn tick(&mut self, view: &View, focused: bool, now: Instant) {
        let Some(handle) = &self.handle else { return };
        if self.paused {
            return;
        }
        if let Some(posted) = self.last_post {
            if now.saturating_duration_since(posted) < POST_EVERY {
                return;
            }
        }
        self.last_post = Some(now);
        let state = self.state_at(now, focused);
        handle.snapshot(self.snapshot(view, state));
    }
}

fn start(config: &PresenceConfig) -> Option<Handle> {
    if !config.active() {
        return None;
    }
    Some(ascode_presence::worker::spawn(config.clone()))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Workspace-relative path with forward slashes, which is what the ignore
/// patterns are written against on every platform.
pub fn relative_path(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) => relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        // Outside the workspace: keep the path, but in the one separator style
        // the ignore patterns are written in.
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with_presence() -> Settings {
        let mut settings = Settings::defaults();
        settings.set("discord.applicationId", "42".into());
        settings
    }

    fn view() -> View {
        View {
            file_name: Some("main.rs".into()),
            file_path_rel: Some("src/main.rs".into()),
            language: Some("rust".into()),
            line_count: Some(10),
            cursor_line: Some(4),
            cursor_col: Some(2),
            workspace_name: Some("demo".into()),
            active_line_text: Some("fn main() {}".into()),
            is_dirty: false,
        }
    }

    #[test]
    fn activity_falls_to_idle_after_the_timeout() {
        let state = State::new(&settings_with_presence());
        assert_eq!(state.state_at(Instant::now(), true), ActivityState::Active);
        let later = Instant::now() + Duration::from_secs(121);
        assert_eq!(state.state_at(later, true), ActivityState::Idle);
        assert_eq!(state.state_at(later, false), ActivityState::Backgrounded);
    }

    #[test]
    fn focus_loss_beats_idle() {
        let state = State::new(&settings_with_presence());
        assert_eq!(
            state.state_at(Instant::now(), false),
            ActivityState::Backgrounded
        );
    }

    #[test]
    fn typing_resets_the_idle_timer() {
        let mut state = State::new(&settings_with_presence());
        state.note_input();
        let soon = Instant::now() + Duration::from_secs(5);
        assert_eq!(state.state_at(soon, true), ActivityState::Active);
    }

    #[test]
    fn the_snapshot_keeps_the_snippet_only_when_asked() {
        let state = State::new(&settings_with_presence());
        assert!(state
            .snapshot(&view(), ActivityState::Active)
            .active_line_text
            .is_none());

        let mut settings = settings_with_presence();
        settings.set("discord.showCodeSnippet", true.into());
        let state = State::new(&settings);
        assert_eq!(
            state
                .snapshot(&view(), ActivityState::Active)
                .active_line_text
                .as_deref(),
            Some("fn main() {}")
        );
    }

    #[test]
    fn posting_is_throttled_to_once_a_second() {
        let mut state = State::new(&settings_with_presence());
        let now = Instant::now();
        state.tick(&view(), true, now);
        assert!(state.last_post.is_some());
        let posted = state.last_post;
        state.tick(&view(), true, now + Duration::from_millis(200));
        assert_eq!(state.last_post, posted);
        state.tick(&view(), true, now + Duration::from_millis(1_100));
        assert!(state.last_post > posted);
    }

    #[test]
    fn pausing_stops_posting_and_can_be_undone() {
        let mut state = State::new(&settings_with_presence());
        state.toggle_paused();
        assert!(state.paused());
        assert!(state.status().paused);
        state.toggle_paused();
        assert!(!state.paused());
    }

    #[test]
    fn without_an_application_id_there_is_no_worker() {
        let state = State::new(&Settings::defaults());
        assert!(state.handle.is_none());
        assert!(!state.configured());
        state.status();
    }

    #[test]
    fn relative_paths_use_forward_slashes() {
        let root = Path::new("/work/demo");
        assert_eq!(
            relative_path(root, Path::new("/work/demo/src/main.rs")),
            "src/main.rs"
        );
        assert_eq!(
            relative_path(root, Path::new("/elsewhere/x.rs")),
            "/elsewhere/x.rs"
        );
    }
}
