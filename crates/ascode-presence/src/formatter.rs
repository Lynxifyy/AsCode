//! Snapshot to Discord activity.
//!
//! The rules live here so the workbench only has to describe what is open, and
//! the tests can pin the exact strings Discord will show.

use crate::model::{
    clamp_text, is_private, snippet_allowed, ActivityState, DiscordActivity, PresenceConfig,
    PresenceSnapshot, MAX_TEXT,
};

/// Icon key and label for a language. The keys match the assets uploaded to the
/// Discord application (`assets/lang_rust.png` and friends).
pub fn language_asset(language: Option<&str>) -> (&'static str, &'static str) {
    match language.unwrap_or("") {
        "rust" => ("lang_rust", "Rust"),
        "typescript" => ("lang_typescript", "TypeScript"),
        "javascript" => ("lang_javascript", "JavaScript"),
        "python" => ("lang_python", "Python"),
        "go" => ("lang_go", "Go"),
        "c" => ("lang_c", "C"),
        "cpp" => ("lang_cpp", "C++"),
        "java" => ("lang_java", "Java"),
        "json" => ("lang_json", "JSON"),
        "toml" => ("lang_toml", "TOML"),
        "yaml" => ("lang_yaml", "YAML"),
        "xml" => ("lang_xml", "XML"),
        "html" => ("lang_html", "HTML"),
        "css" => ("lang_css", "CSS"),
        "sql" => ("lang_sql", "SQL"),
        "lua" => ("lang_lua", "Lua"),
        "luau" => ("lang_luau", "Luau"),
        "markdown" => ("lang_markdown", "Markdown"),
        "shell" => ("lang_shell", "Shell"),
        _ => ("ascode_logo", "AsCode"),
    }
}

/// A file name that is safe to show, or the opaque placeholder.
fn display_name(snapshot: &PresenceSnapshot, config: &PresenceConfig) -> Option<String> {
    if is_private(snapshot.file_path_rel.as_deref(), config) {
        return Some("a private file".to_string());
    }
    snapshot.file_name.clone()
}

/// The line the caret is on, if snippet mode is on and the line is safe.
fn snippet(snapshot: &PresenceSnapshot, config: &PresenceConfig) -> Option<String> {
    if !config.show_code_snippet || is_private(snapshot.file_path_rel.as_deref(), config) {
        return None;
    }
    let raw = snapshot.active_line_text.as_deref()?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || !snippet_allowed(&collapsed) {
        return None;
    }
    Some(clamp_text(&collapsed, config.snippet_max_chars))
}

fn file_part(snapshot: &PresenceSnapshot, config: &PresenceConfig) -> Option<String> {
    if !config.show_file_name {
        return None;
    }
    let name = display_name(snapshot, config)?;
    match (config.show_line_count, snapshot.line_count) {
        (true, Some(lines)) => Some(format!("{name} ({lines} lines)")),
        _ => Some(name),
    }
}

/// Which badge sits in the small asset slot. Discord has two, and the platform
/// is the more surprising fact on a phone, while desktop keeps the state there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Desktop,
    Android,
}

impl Platform {
    /// What this build runs on.
    pub fn here() -> Platform {
        if cfg!(target_os = "android") {
            Platform::Android
        } else {
            Platform::Desktop
        }
    }
}

/// Build the activity for a snapshot. `None` when the state has nothing to
/// show (backgrounded), which the caller turns into a `clear`.
pub fn build(snapshot: &PresenceSnapshot, config: &PresenceConfig) -> Option<DiscordActivity> {
    build_for(snapshot, config, Platform::here())
}

pub fn build_for(
    snapshot: &PresenceSnapshot,
    config: &PresenceConfig,
    platform: Platform,
) -> Option<DiscordActivity> {
    if snapshot.state == ActivityState::Backgrounded {
        return None;
    }
    let (large_image, large_text) = language_asset(if config.show_language {
        snapshot.language_id.as_deref()
    } else {
        None
    });
    let file = file_part(snapshot, config);
    let cursor = if config.show_cursor_position {
        match (snapshot.cursor_line, snapshot.cursor_col) {
            (Some(line), Some(col)) => Some(format!("Ln {line}, Col {col}")),
            _ => None,
        }
    } else {
        None
    };
    let workspace = if config.show_workspace {
        snapshot
            .workspace_name
            .as_ref()
            .map(|name| format!("Workspace: {name}"))
    } else {
        None
    };

    let has_file = snapshot.file_name.is_some();
    let (details, state, small_image, small_text) = match snapshot.state {
        ActivityState::Backgrounded => return None,
        ActivityState::Idle => {
            let details = match &file {
                Some(file) => format!("Idle · {file}"),
                None => "Idle".to_string(),
            };
            (
                details,
                workspace,
                Some("state_idle".to_string()),
                Some("Idle".to_string()),
            )
        }
        ActivityState::Active => match (has_file, &file) {
            (true, file) => {
                let state = match (snippet(snapshot, config), file) {
                    (Some(snippet), Some(file)) => Some(format!("{file} · {snippet}")),
                    (Some(snippet), None) => Some(snippet),
                    (None, _) => join(&[workspace, cursor]),
                };
                let details = match file {
                    Some(file) => format!("Editing {file}"),
                    None => "Editing".to_string(),
                };
                (
                    details,
                    state,
                    Some("state_active".to_string()),
                    Some("Editing".to_string()),
                )
            }
            (false, _) => (
                "Browsing workspace".to_string(),
                join(&[workspace, cursor]),
                Some("state_active".to_string()),
                Some("Browsing".to_string()),
            ),
        },
    };

    let (small_image, small_text) = match platform {
        Platform::Desktop => (small_image, small_text),
        Platform::Android => (
            Some("platform_android".to_string()),
            Some(match &small_image {
                Some(image) if image == "state_idle" => "AsCode on Android · Idle".to_string(),
                _ => "AsCode on Android".to_string(),
            }),
        ),
    };

    Some(DiscordActivity {
        name: "AsCode".to_string(),
        details: if details.is_empty() {
            None
        } else {
            Some(clamp_text(&details, MAX_TEXT))
        },
        state: state.map(|text| clamp_text(&text, MAX_TEXT)),
        start_timestamp: config
            .show_elapsed_time
            .then_some(snapshot.session_started_at),
        large_image: large_image.to_string(),
        large_text: Some(large_text.to_string()),
        small_image,
        small_text,
    })
}

/// Join the parts that survive with the separator Discord users expect, and
/// drop empty ones so we never send `" · "`.
fn join(parts: &[Option<String>]) -> Option<String> {
    let kept: Vec<&str> = parts
        .iter()
        .filter_map(|part| part.as_deref())
        .filter(|part| !part.is_empty())
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascode_config::Settings;
    use serde_json::Value;

    fn config() -> PresenceConfig {
        let mut settings = Settings::defaults();
        settings.set("discord.applicationId", Value::from("42"));
        PresenceConfig::from_settings(&settings)
    }

    fn snapshot() -> PresenceSnapshot {
        let mut snapshot = PresenceSnapshot::new(ActivityState::Active, 1_700_000_000);
        snapshot.file_name = Some("main.rs".into());
        snapshot.file_path_rel = Some("crates/demo/src/main.rs".into());
        snapshot.language_id = Some("rust".into());
        snapshot.line_count = Some(142);
        snapshot.cursor_line = Some(48);
        snapshot.cursor_col = Some(12);
        snapshot.workspace_name = Some("ascode-gui".into());
        snapshot
    }

    #[test]
    fn an_active_file_reads_like_the_spec() {
        let activity = build(&snapshot(), &config()).expect("an active activity");
        assert_eq!(
            activity.details.as_deref(),
            Some("Editing main.rs (142 lines)")
        );
        assert_eq!(
            activity.state.as_deref(),
            Some("Workspace: ascode-gui · Ln 48, Col 12")
        );
        assert_eq!(activity.large_image, "lang_rust");
        assert_eq!(activity.large_text.as_deref(), Some("Rust"));
        assert_eq!(activity.small_image.as_deref(), Some("state_active"));
        assert_eq!(activity.start_timestamp, Some(1_700_000_000));
    }

    #[test]
    fn idle_changes_the_labels_and_drops_the_cursor() {
        let mut snapshot = snapshot();
        snapshot.state = ActivityState::Idle;
        let activity = build(&snapshot, &config()).expect("an idle activity");
        assert_eq!(
            activity.details.as_deref(),
            Some("Idle · main.rs (142 lines)")
        );
        assert_eq!(activity.state.as_deref(), Some("Workspace: ascode-gui"));
        assert_eq!(activity.small_image.as_deref(), Some("state_idle"));
    }

    #[test]
    fn no_file_means_browsing() {
        let mut snapshot = snapshot();
        snapshot.file_name = None;
        snapshot.file_path_rel = None;
        let activity = build(&snapshot, &config()).expect("a browsing activity");
        assert_eq!(activity.details.as_deref(), Some("Browsing workspace"));
        assert_eq!(activity.large_image, "lang_rust");
    }

    #[test]
    fn backgrounded_clears() {
        let mut snapshot = snapshot();
        snapshot.state = ActivityState::Backgrounded;
        assert!(build(&snapshot, &config()).is_none());
    }

    #[test]
    fn a_private_file_never_shows_its_name() {
        let mut snapshot = snapshot();
        snapshot.file_name = Some(".env".into());
        snapshot.file_path_rel = Some(".env".into());
        let activity = build(&snapshot, &config()).expect("an activity");
        assert_eq!(
            activity.details.as_deref(),
            Some("Editing a private file (142 lines)")
        );
        assert!(!format!("{activity:?}").contains(".env"));
    }

    #[test]
    fn snippet_mode_replaces_the_second_line() {
        let mut config = config();
        assert!(build(&snapshot(), &config)
            .unwrap()
            .state
            .unwrap()
            .contains("Ln 48"));
        config.show_code_snippet = true;
        let mut snapshot = snapshot();
        snapshot.active_line_text = Some("    fn render_tab(&mut self, ui: &mut Ui) {".into());
        let activity = build(&snapshot, &config).unwrap();
        assert_eq!(
            activity.state.as_deref(),
            Some("main.rs (142 lines) · fn render_tab(&mut self, ui: &mut Ui) {")
        );
    }

    #[test]
    fn a_secret_line_falls_back_to_the_cursor_position() {
        let mut config = config();
        config.show_code_snippet = true;
        let mut snapshot = snapshot();
        snapshot.active_line_text = Some("let token = \"abc\";".into());
        let activity = build(&snapshot, &config).unwrap();
        assert_eq!(
            activity.state.as_deref(),
            Some("Workspace: ascode-gui · Ln 48, Col 12")
        );
    }

    #[test]
    fn snippets_are_clipped_to_the_configured_length() {
        let mut config = config();
        config.show_code_snippet = true;
        config.snippet_max_chars = 12;
        let mut snapshot = snapshot();
        snapshot.active_line_text = Some("let value = compute_something_long();".into());
        let activity = build(&snapshot, &config).unwrap();
        let state = activity.state.unwrap();
        let snippet = state.rsplit(" · ").next().unwrap();
        assert_eq!(snippet.chars().count(), 12);
    }

    #[test]
    fn every_toggle_off_leaves_only_the_name() {
        let mut config = config();
        config.show_file_name = false;
        config.show_workspace = false;
        config.show_line_count = false;
        config.show_cursor_position = false;
        config.show_language = false;
        config.show_elapsed_time = false;
        let activity = build(&snapshot(), &config).unwrap();
        assert_eq!(activity.details.as_deref(), Some("Editing"));
        assert_eq!(activity.state, None);
        assert_eq!(activity.large_image, "ascode_logo");
        assert_eq!(activity.start_timestamp, None);
    }

    #[test]
    fn android_puts_the_phone_in_the_badge_slot() {
        let activity = build_for(&snapshot(), &config(), Platform::Android).unwrap();
        assert_eq!(activity.small_image.as_deref(), Some("platform_android"));
        assert_eq!(activity.small_text.as_deref(), Some("AsCode on Android"));
        let mut idle = snapshot();
        idle.state = ActivityState::Idle;
        let activity = build_for(&idle, &config(), Platform::Android).unwrap();
        assert_eq!(
            activity.small_text.as_deref(),
            Some("AsCode on Android · Idle")
        );
        // Desktop keeps the state in that slot.
        let activity = build_for(&snapshot(), &config(), Platform::Desktop).unwrap();
        assert_eq!(activity.small_image.as_deref(), Some("state_active"));
    }

    #[test]
    fn every_mapped_asset_is_in_the_repository() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let mut keys = vec![
            "ascode_logo",
            "state_active",
            "state_idle",
            "platform_android",
        ];
        for language in [
            "rust",
            "typescript",
            "javascript",
            "python",
            "go",
            "c",
            "cpp",
            "java",
            "json",
            "toml",
            "yaml",
            "xml",
            "html",
            "css",
            "sql",
            "markdown",
            "shell",
            "lua",
            "luau",
            "plaintext",
        ] {
            keys.push(language_asset(Some(language)).0);
        }
        for key in keys {
            let path = root.join(format!("{key}.png"));
            assert!(path.is_file(), "{} is missing", path.display());
        }
    }

    #[test]
    fn languages_map_to_asset_keys() {
        assert_eq!(language_asset(Some("typescript")).0, "lang_typescript");
        assert_eq!(language_asset(Some("cpp")).1, "C++");
        assert_eq!(language_asset(Some("plaintext")).0, "ascode_logo");
        assert_eq!(language_asset(None).0, "ascode_logo");
    }

    #[test]
    fn the_payload_has_the_shape_discord_expects() {
        let activity = build(&snapshot(), &config()).unwrap();
        let payload = activity.to_payload();
        assert_eq!(payload["details"], "Editing main.rs (142 lines)");
        assert_eq!(payload["assets"]["large_image"], "lang_rust");
        assert_eq!(payload["assets"]["small_image"], "state_active");
        assert_eq!(payload["timestamps"]["start"], 1_700_000_000u64);
        assert_eq!(payload["instance"], false);
        assert!(payload.get("name").is_none());
    }
}
