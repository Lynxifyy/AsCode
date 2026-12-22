//! What AsCode tells Discord, and the rules for telling it.
//!
//! Nothing in this module touches a socket: the snapshot is built by the
//! workbench, `formatter` turns it into an activity, and a transport sends it.

use ascode_config::Settings;

/// Longest string Discord accepts in `details` or `state`.
pub const MAX_TEXT: usize = 128;

/// Discord rate-limits `SET_ACTIVITY`; one call every fifteen seconds is far
/// below the limit and still feels live.
pub const MIN_INTERVAL_SECS: u64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    Active,
    Idle,
    Backgrounded,
}

impl ActivityState {
    pub fn as_str(self) -> &'static str {
        match self {
            ActivityState::Active => "active",
            ActivityState::Idle => "idle",
            ActivityState::Backgrounded => "backgrounded",
        }
    }
}

/// Everything the workbench knows about the editor right now that the presence
/// layer is allowed to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceSnapshot {
    pub state: ActivityState,
    pub file_name: Option<String>,
    /// Workspace-relative path, used to match the ignore patterns.
    pub file_path_rel: Option<String>,
    /// `LanguageId::as_str()` of the active document.
    pub language_id: Option<String>,
    pub line_count: Option<usize>,
    /// One-based, for display.
    pub cursor_line: Option<u32>,
    /// One-based, for display.
    pub cursor_col: Option<u32>,
    pub workspace_name: Option<String>,
    /// Only filled in when `showCodeSnippet` is on.
    pub active_line_text: Option<String>,
    pub is_dirty: bool,
    /// Unix epoch seconds, so the elapsed timer survives a resend.
    pub session_started_at: u64,
}

impl PresenceSnapshot {
    pub fn new(state: ActivityState, session_started_at: u64) -> Self {
        PresenceSnapshot {
            state,
            file_name: None,
            file_path_rel: None,
            language_id: None,
            line_count: None,
            cursor_line: None,
            cursor_col: None,
            workspace_name: None,
            active_line_text: None,
            is_dirty: false,
            session_started_at,
        }
    }

    /// True when the user has nothing open, which is its own presence state.
    pub fn is_browsing(&self) -> bool {
        self.file_name.is_none()
    }
}

/// The payload that goes to Discord. Equality drives the dedupe in `Service`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscordActivity {
    /// Display name; not part of the RPC schema, so it is never sent.
    #[serde(default)]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_timestamp: Option<u64>,
    pub large_image: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_text: Option<String>,
}

impl DiscordActivity {
    /// The `activity` object Discord actually expects. `name` is ours, for the
    /// status bar; the RPC schema does not define it, so it is not sent.
    pub fn to_payload(&self) -> serde_json::Value {
        let mut assets = serde_json::Map::new();
        assets.insert("large_image".into(), self.large_image.clone().into());
        if let Some(text) = &self.large_text {
            assets.insert("large_text".into(), text.clone().into());
        }
        if let Some(image) = &self.small_image {
            assets.insert("small_image".into(), image.clone().into());
        }
        if let Some(text) = &self.small_text {
            assets.insert("small_text".into(), text.clone().into());
        }
        let mut object = serde_json::Map::new();
        if let Some(details) = &self.details {
            object.insert("details".into(), details.clone().into());
        }
        if let Some(state) = &self.state {
            object.insert("state".into(), state.clone().into());
        }
        if let Some(start) = self.start_timestamp {
            object.insert("timestamps".into(), serde_json::json!({ "start": start }));
        }
        object.insert("assets".into(), assets.into());
        object.insert("instance".into(), false.into());
        object.into()
    }
}

/// `discord.*` from `settings.json`, with the environment as an override for
/// the application id so a dev build can point at its own app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceConfig {
    pub enabled: bool,
    pub application_id: String,
    pub show_file_name: bool,
    pub show_workspace: bool,
    pub show_line_count: bool,
    pub show_cursor_position: bool,
    pub show_language: bool,
    pub show_elapsed_time: bool,
    pub show_code_snippet: bool,
    pub snippet_max_chars: usize,
    pub idle_timeout_seconds: u64,
    pub background_grace_seconds: u64,
    pub ignore_patterns: Vec<String>,
    pub transport: TransportChoice,
    pub bridge_address: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportChoice {
    /// IPC on desktop, bridge on Android.
    Auto,
    Ipc,
    Bridge,
}

pub const DEFAULT_IGNORE: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/*.pem",
    "**/*.key",
    "**/secrets/**",
    "**/auth.json",
];

impl PresenceConfig {
    pub fn from_settings(settings: &Settings) -> Self {
        let text = |key: &str| settings.get_str(key).map(str::to_string);
        let flag = |key: &str, default: bool| settings.get_bool(key).unwrap_or(default);
        let number = |key: &str, default: i64| settings.get_i64(key).unwrap_or(default);
        let mut ignore = settings
            .get("discord.ignorePatterns")
            .and_then(|value| value.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if ignore.is_empty() {
            ignore = DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect();
        }
        let application_id = std::env::var("ASCODE_DISCORD_APPLICATION_ID")
            .ok()
            .filter(|id| !id.trim().is_empty())
            .or_else(|| text("discord.applicationId").filter(|id| !id.trim().is_empty()))
            .unwrap_or_default();
        PresenceConfig {
            enabled: flag("discord.enabled", true),
            application_id,
            show_file_name: flag("discord.showFileName", true),
            show_workspace: flag("discord.showWorkspace", true),
            show_line_count: flag("discord.showLineCount", true),
            show_cursor_position: flag("discord.showCursorPosition", true),
            show_language: flag("discord.showLanguage", true),
            show_elapsed_time: flag("discord.showElapsedTime", true),
            show_code_snippet: flag("discord.showCodeSnippet", false),
            snippet_max_chars: number("discord.snippetMaxChars", 64).clamp(0, 96) as usize,
            idle_timeout_seconds: number("discord.idleTimeoutSeconds", 120).clamp(10, 86_400)
                as u64,
            background_grace_seconds: number("discord.backgroundGraceSeconds", 60).clamp(0, 3_600)
                as u64,
            ignore_patterns: ignore,
            transport: match text("discord.transport").as_deref() {
                Some("ipc") => TransportChoice::Ipc,
                Some("bridge") => TransportChoice::Bridge,
                _ => TransportChoice::Auto,
            },
            bridge_address: text("discord.bridgeAddress")
                .unwrap_or_else(|| DEFAULT_BRIDGE_ADDRESS.to_string()),
        }
    }

    /// Presence only runs with a toggle and an application id.
    pub fn active(&self) -> bool {
        self.enabled && !self.application_id.trim().is_empty()
    }
}

pub const DEFAULT_BRIDGE_ADDRESS: &str = "127.0.0.1:6466";

/// Clip to `limit` characters, counting characters rather than bytes so a CJK
/// filename cannot be cut mid-character.
pub fn clamp_text(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Files whose names must never appear: the ignore patterns plus the secret
/// heuristic that catches a `.env.local` even without a pattern.
pub fn is_private(path: Option<&str>, config: &PresenceConfig) -> bool {
    let Some(path) = path else {
        return false;
    };
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if name.starts_with(".env") || name == "auth.json" || name.ends_with(".pem") {
        return true;
    }
    config
        .ignore_patterns
        .iter()
        .any(|pattern| ascode_workspace::glob_match(pattern, path))
}

/// A single line is allowed through only if it looks like code and holds no
/// credential-shaped text.
pub fn snippet_allowed(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const SECRETS: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
        "bearer ",
        "-----begin",
        "authorization:",
    ];
    if SECRETS.iter().any(|needle| lower.contains(needle)) {
        return false;
    }
    // A long run of high-entropy-looking characters is a credential, not code.
    let opaque = line
        .split(|c: char| c.is_whitespace() || "\"'`=:,;(){}[]".contains(c))
        .any(|chunk| {
            chunk.len() >= 32 && chunk.chars().filter(|c| c.is_ascii_alphanumeric()).count() >= 28
        });
    !opaque
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> PresenceConfig {
        let mut settings = Settings::defaults();
        settings.set("discord.applicationId", "123".into());
        PresenceConfig::from_settings(&settings)
    }

    #[test]
    fn settings_turn_into_a_config() {
        let config = config();
        assert!(config.enabled);
        assert_eq!(config.application_id, "123");
        assert!(!config.show_code_snippet, "snippet mode is opt-in");
        assert_eq!(config.idle_timeout_seconds, 120);
        assert_eq!(config.background_grace_seconds, 60);
        assert!(config.active());
    }

    #[test]
    fn a_missing_application_id_turns_presence_off() {
        let config = PresenceConfig::from_settings(&Settings::defaults());
        assert!(!config.active());
    }

    #[test]
    fn text_is_clipped_by_characters_not_bytes() {
        let long = "é".repeat(200);
        let clipped = clamp_text(&long, 10);
        assert_eq!(clipped.chars().count(), 10);
        assert!(clipped.ends_with('…'));
        assert_eq!(clamp_text("  short  ", 128), "short");
    }

    #[test]
    fn private_files_are_masked_by_pattern_and_by_name() {
        let config = config();
        assert!(is_private(Some(".env"), &config));
        assert!(is_private(Some("config/.env.local"), &config));
        assert!(is_private(Some("keys/server.pem"), &config));
        assert!(is_private(Some("auth.json"), &config));
        assert!(is_private(Some("app/secrets/token.txt"), &config));
        assert!(!is_private(Some("src/main.rs"), &config));
        assert!(!is_private(None, &config));
    }

    #[test]
    fn credentials_never_reach_a_snippet() {
        assert!(snippet_allowed("fn main() { run(); }"));
        assert!(!snippet_allowed("let api_key = \"abc\";"));
        assert!(!snippet_allowed("Authorization: Bearer xyz"));
        assert!(!snippet_allowed("9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f00"));
    }
}
