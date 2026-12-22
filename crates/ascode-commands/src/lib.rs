//! Command registry and fuzzy command palette, the Rust equivalent of
//! VS Code's `CommandsRegistry` plus quick-input scoring.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub title: String,
    pub category: Option<String>,
    pub keybinding: Option<String>,
    pub enabled: bool,
}

impl Command {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Command {
            id: id.into(),
            title: title.into(),
            category: None,
            keybinding: None,
            enabled: true,
        }
    }

    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    pub fn with_keybinding(mut self, chord: impl Into<String>) -> Self {
        self.keybinding = Some(chord.into());
        self
    }

    /// `Category: Title`, as shown in the palette.
    pub fn label(&self) -> String {
        match &self.category {
            Some(category) => format!("{category}: {}", self.title),
            None => self.title.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    NotFound(String),
    Disabled(String),
    Failed(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommandError::NotFound(id) => write!(f, "command not found: {id}"),
            CommandError::Disabled(id) => write!(f, "command is disabled: {id}"),
            CommandError::Failed(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for CommandError {}

pub type Handler = Box<dyn Fn(Option<&str>) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
pub struct Registry {
    commands: BTreeMap<String, Command>,
    handlers: BTreeMap<String, Handler>,
}

impl Registry {
    pub fn new() -> Self {
        Registry::default()
    }

    pub fn register(&mut self, command: Command) {
        self.commands.insert(command.id.clone(), command);
    }

    pub fn register_with(&mut self, command: Command, handler: Handler) {
        self.handlers.insert(command.id.clone(), handler);
        self.register(command);
    }

    pub fn unregister(&mut self, id: &str) -> Option<Command> {
        self.handlers.remove(id);
        self.commands.remove(id)
    }

    pub fn get(&self, id: &str) -> Option<&Command> {
        self.commands.get(id)
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.commands.keys().map(|s| s.as_str())
    }

    pub fn execute(&self, id: &str, args: Option<&str>) -> Result<(), CommandError> {
        let command = self
            .commands
            .get(id)
            .ok_or_else(|| CommandError::NotFound(id.into()))?;
        if !command.enabled {
            return Err(CommandError::Disabled(id.into()));
        }
        match self.handlers.get(id) {
            Some(handler) => handler(args).map_err(CommandError::Failed),
            None => Ok(()),
        }
    }

    /// Rank commands for a palette query. Empty queries return everything
    /// sorted by label, matching VS Code's quick pick behaviour.
    pub fn palette(&self, query: &str) -> Vec<&Command> {
        let mut matches: Vec<(i64, &Command)> = self
            .commands
            .values()
            .filter(|c| c.enabled)
            .filter_map(|c| fuzzy_score(&c.label(), query).map(|score| (score, c)))
            .collect();
        matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label().cmp(&b.1.label())));
        matches.into_iter().map(|(_, c)| c).collect()
    }
}

/// Subsequence fuzzy match with bonuses for word starts, camel humps and
/// consecutive runs. Returns `None` when `query` is not a subsequence.
pub fn fuzzy_score(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = haystack.chars().collect();
    let needle: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).collect();
    let lower: Vec<char> = hay.iter().flat_map(|c| c.to_lowercase()).collect();
    let mut score: i64 = 0;
    let mut hi = 0usize;
    let mut previous_match: Option<usize> = None;
    for &want in &needle {
        let mut found = None;
        while hi < lower.len() {
            if lower[hi] == want {
                found = Some(hi);
                break;
            }
            hi += 1;
        }
        let idx = found?;
        score += 10;
        if idx == 0 {
            score += 20;
        } else if matches!(hay[idx - 1], ' ' | '_' | '-' | '.' | '/' | ':') {
            score += 15;
        } else if hay[idx].is_uppercase() && hay[idx - 1].is_lowercase() {
            score += 12;
        }
        if previous_match == Some(idx.wrapping_sub(1)) {
            score += 8;
        }
        previous_match = Some(idx);
        hi = idx + 1;
    }
    // Prefer shorter labels and matches that start early.
    score -= haystack.chars().count() as i64 / 2;
    Some(score)
}

/// The default command set exposed by the desktop and Android workbenches.
pub fn default_commands() -> Registry {
    let mut registry = Registry::new();
    let commands = [
        (
            "workbench.action.files.save",
            "Save",
            "File",
            Some("Ctrl+S"),
        ),
        ("workbench.action.files.saveAll", "Save All", "File", None),
        (
            "workbench.action.files.openFile",
            "Open File...",
            "File",
            Some("Ctrl+O"),
        ),
        (
            "workbench.action.quickOpen",
            "Go to File...",
            "Go",
            Some("Ctrl+P"),
        ),
        (
            "workbench.action.showCommands",
            "Show All Commands",
            "View",
            Some("Ctrl+Shift+P"),
        ),
        (
            "workbench.view.explorer",
            "Show Explorer",
            "View",
            Some("Ctrl+Shift+E"),
        ),
        (
            "workbench.view.search",
            "Show Search",
            "View",
            Some("Ctrl+Shift+F"),
        ),
        (
            "workbench.view.scm",
            "Show Source Control",
            "View",
            Some("Ctrl+Shift+G"),
        ),
        (
            "workbench.view.run",
            "Show Run and Debug",
            "View",
            Some("Ctrl+Shift+D"),
        ),
        (
            "workbench.view.extensions",
            "Show Extensions",
            "View",
            Some("Ctrl+Shift+X"),
        ),
        (
            "workbench.extensions.installExtension",
            "Install Extension from VSIX...",
            "Extensions",
            None,
        ),
        (
            "scm.refresh",
            "Refresh Source Control",
            "Source Control",
            None,
        ),
        (
            "scm.commit",
            "Commit Staged Changes",
            "Source Control",
            None,
        ),
        ("scm.stash", "Stash All Changes", "Source Control", None),
        (
            "workbench.action.findInFiles",
            "Find in Files",
            "Search",
            Some("Ctrl+Shift+F"),
        ),
        (
            "workbench.action.toggleSidebarVisibility",
            "Toggle Sidebar",
            "View",
            Some("Ctrl+B"),
        ),
        ("workbench.action.togglePanel", "Toggle Panel", "View", None),
        (
            "workbench.action.terminal.toggleTerminal",
            "Toggle Terminal",
            "Terminal",
            Some("Ctrl+`"),
        ),
        (
            "workbench.action.terminal.new",
            "New Terminal",
            "Terminal",
            Some("Ctrl+Shift+`"),
        ),
        (
            "workbench.action.terminal.kill",
            "Kill Terminal",
            "Terminal",
            None,
        ),
        (
            "workbench.action.closeActiveEditor",
            "Close Editor",
            "View",
            Some("Ctrl+W"),
        ),
        ("workbench.action.nextEditor", "Next Editor", "View", None),
        (
            "workbench.action.previousEditor",
            "Previous Editor",
            "View",
            None,
        ),
        (
            "workbench.action.gotoLine",
            "Go to Line...",
            "Go",
            Some("Ctrl+G"),
        ),
        (
            "workbench.action.reloadWindow",
            "Reload Window",
            "Developer",
            None,
        ),
        (
            "editor.action.commentLine",
            "Toggle Line Comment",
            "Editor",
            Some("Ctrl+/"),
        ),
        (
            "merge.openMergeEditor",
            "Merge: Open Merge Editor",
            "Merge",
            None,
        ),
        ("editor.fold", "Fold Region", "Editor", None),
        ("editor.unfold", "Unfold Region", "Editor", None),
        ("editor.foldAll", "Fold All", "Editor", None),
        ("editor.unfoldAll", "Unfold All", "Editor", None),
        (
            "editor.action.smartSelect.expand",
            "Expand Selection",
            "Selection",
            Some("Shift+Alt+Right"),
        ),
        (
            "editor.action.smartSelect.shrink",
            "Shrink Selection",
            "Selection",
            Some("Shift+Alt+Left"),
        ),
        (
            "editor.emmet.expandAbbreviation",
            "Emmet: Expand Abbreviation",
            "Editor",
            None,
        ),
        (
            "editor.action.formatDocument",
            "Format Document",
            "Editor",
            Some("Shift+Alt+F"),
        ),
        (
            "editor.action.rename",
            "Rename Symbol",
            "Editor",
            Some("F2"),
        ),
        (
            "editor.action.revealDefinition",
            "Go to Definition",
            "Editor",
            Some("F12"),
        ),
        (
            "editor.action.revealReferences",
            "Go to References",
            "Editor",
            Some("Shift+F12"),
        ),
        (
            "workbench.action.gotoSymbol",
            "Go to Symbol in File...",
            "Go",
            Some("Ctrl+Shift+O"),
        ),
        (
            "editor.action.quickFix",
            "Quick Fix...",
            "Editor",
            Some("Ctrl+."),
        ),
        ("editor.action.showHover", "Show Hover", "Editor", None),
        (
            "deleteWordLeft",
            "Delete Word Left",
            "Edit",
            Some("Ctrl+Backspace"),
        ),
        (
            "deleteWordRight",
            "Delete Word Right",
            "Edit",
            Some("Ctrl+Delete"),
        ),
        (
            "removeSecondaryCursors",
            "Remove Secondary Cursors",
            "Selection",
            Some("Escape"),
        ),
        (
            "editor.action.addSelectionToNextFindMatch",
            "Add Selection to Next Find Match",
            "Editor",
            Some("Ctrl+D"),
        ),
        (
            "editor.action.deleteLines",
            "Delete Line",
            "Editor",
            Some("Ctrl+Shift+K"),
        ),
        (
            "editor.action.moveLinesUpAction",
            "Move Line Up",
            "Editor",
            Some("Alt+Up"),
        ),
        (
            "editor.action.moveLinesDownAction",
            "Move Line Down",
            "Editor",
            Some("Alt+Down"),
        ),
        (
            "editor.action.copyLinesDownAction",
            "Duplicate Line",
            "Editor",
            Some("Shift+Alt+Down"),
        ),
        (
            "editor.action.insertLineAfter",
            "Insert Line Below",
            "Editor",
            Some("Ctrl+Enter"),
        ),
        (
            "editor.action.insertLineBefore",
            "Insert Line Above",
            "Editor",
            None,
        ),
        (
            "editor.action.copyLinesUpAction",
            "Copy Line Up",
            "Editor",
            Some("Shift+Alt+Up"),
        ),
        (
            "editor.action.joinLines",
            "Join Lines",
            "Editor",
            Some("Ctrl+J"),
        ),
        (
            "editor.action.transformToUppercase",
            "Transform to Uppercase",
            "Editor",
            None,
        ),
        (
            "editor.action.transformToLowercase",
            "Transform to Lowercase",
            "Editor",
            None,
        ),
        (
            "editor.action.transformToTitlecase",
            "Transform to Title Case",
            "Editor",
            None,
        ),
        (
            "editor.action.sortLinesAscending",
            "Sort Lines Ascending",
            "Editor",
            None,
        ),
        (
            "editor.action.sortLinesDescending",
            "Sort Lines Descending",
            "Editor",
            None,
        ),
        (
            "editor.action.trimTrailingWhitespace",
            "Trim Trailing Whitespace",
            "Editor",
            None,
        ),
        (
            "editor.action.transposeLetters",
            "Transpose Letters",
            "Editor",
            None,
        ),
        (
            "editor.action.insertCursorAtEndOfEachLineSelected",
            "Add Cursors to Line Ends",
            "Selection",
            Some("Shift+Alt+I"),
        ),
        (
            "deleteAllLeft",
            "Delete All Left",
            "Edit",
            Some("Ctrl+Shift+Backspace"),
        ),
        (
            "deleteAllRight",
            "Delete All Right",
            "Edit",
            Some("Ctrl+Shift+Delete"),
        ),
        (
            "editor.action.indentLines",
            "Indent Lines",
            "Editor",
            Some("Tab"),
        ),
        (
            "editor.action.outdentLines",
            "Outdent Lines",
            "Editor",
            Some("Shift+Tab"),
        ),
        (
            "workbench.action.closeOtherEditors",
            "Close Other Editors",
            "View",
            None,
        ),
        (
            "workbench.action.closeEditorsToTheRight",
            "Close Editors to the Right",
            "View",
            None,
        ),
        (
            "workbench.action.quickOpenPreviousRecentlyUsedEditor",
            "Show Previous Editor",
            "View",
            Some("Ctrl+Tab"),
        ),
        ("undo", "Undo", "Edit", Some("Ctrl+Z")),
        ("redo", "Redo", "Edit", Some("Ctrl+Shift+Z")),
        (
            "editor.action.clipboardCopyAction",
            "Copy",
            "Edit",
            Some("Ctrl+C"),
        ),
        (
            "editor.action.clipboardCutAction",
            "Cut",
            "Edit",
            Some("Ctrl+X"),
        ),
        (
            "editor.action.clipboardPasteAction",
            "Paste",
            "Edit",
            Some("Ctrl+V"),
        ),
        (
            "editor.action.selectAll",
            "Select All",
            "Edit",
            Some("Ctrl+A"),
        ),
        (
            "selection.cursorUp",
            "Add Cursor Above",
            "Selection",
            Some("Ctrl+Alt+Up"),
        ),
        (
            "selection.cursorDown",
            "Add Cursor Below",
            "Selection",
            Some("Ctrl+Alt+Down"),
        ),
        (
            "ascode.action.commandPalette",
            "Command Palette",
            "View",
            Some("Ctrl+Shift+P"),
        ),
        (
            "workbench.action.files.openFolder",
            "Open Folder...",
            "File",
            Some("Ctrl+K Ctrl+O"),
        ),
        (
            "workbench.action.files.openWorkspace",
            "Open Workspace...",
            "File",
            None,
        ),
        (
            "workbench.action.files.addFolder",
            "Add Folder to Workspace...",
            "File",
            None,
        ),
        (
            "workbench.action.files.saveWorkspace",
            "Save Workspace",
            "File",
            None,
        ),
        ("workbench.view.projects", "Show Projects", "View", None),
        (
            "workbench.view.testing",
            "Show Testing",
            "View",
            Some("Ctrl+Shift+T"),
        ),
        ("test.runAll", "Run All Tests", "Testing", None),
        ("test.refresh", "Refresh Tests", "Testing", None),
        ("test.stop", "Stop Test Run", "Testing", None),
        ("scm.push", "Push", "Source Control", None),
        ("scm.pull", "Pull", "Source Control", None),
        (
            "workbench.action.openSettings",
            "Open Settings",
            "Preferences",
            Some("Ctrl+,"),
        ),
        (
            "workbench.action.openGlobalKeybindings",
            "Open Keyboard Shortcuts",
            "Preferences",
            Some("Ctrl+K Ctrl+S"),
        ),
        (
            "workbench.action.selectTheme",
            "Color Theme...",
            "Preferences",
            Some("Ctrl+K Ctrl+T"),
        ),
        (
            "workbench.action.openWalkthrough",
            "Open Walkthrough...",
            "Help",
            None,
        ),
        ("workbench.action.accounts", "Accounts", "Preferences", None),
        (
            "workbench.action.githubSignIn",
            "Sign in to GitHub",
            "Accounts",
            None,
        ),
        ("workbench.action.about", "About AsCode", "Help", None),
        (
            "workbench.action.feedback",
            "Provide Feedback",
            "Help",
            None,
        ),
        ("workbench.action.showWelcome", "Welcome", "Help", None),
    ];
    for (id, title, category, keybinding) in commands {
        let mut command = Command::new(id, title).with_category(category);
        if let Some(chord) = keybinding {
            command = command.with_keybinding(chord);
        }
        registry.register(command);
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_subsequence_with_ranking() {
        assert!(fuzzy_score("Open File...", "opfil").is_some());
        assert!(fuzzy_score("Open File...", "zzz").is_none());
        let exact = fuzzy_score("Save", "save").unwrap();
        let loose = fuzzy_score("Save All", "save").unwrap();
        assert!(exact > loose);
    }

    #[test]
    fn palette_ranks_best_match_first() {
        let registry = default_commands();
        let results = registry.palette("save");
        assert_eq!(results[0].title, "Save");
        assert!(results.iter().any(|c| c.title == "Save All"));
    }

    #[test]
    fn palette_empty_query_lists_everything() {
        let registry = default_commands();
        assert_eq!(registry.palette("").len(), registry.len());
    }

    #[test]
    fn execute_dispatches_and_reports_errors() {
        let mut registry = Registry::new();
        let mut command = Command::new("test.echo", "Echo");
        registry.register_with(
            command.clone(),
            Box::new(|args| {
                if args == Some("boom") {
                    Err("boom".into())
                } else {
                    Ok(())
                }
            }),
        );
        assert!(registry.execute("test.echo", Some("ok")).is_ok());
        assert_eq!(
            registry.execute("test.echo", Some("boom")),
            Err(CommandError::Failed("boom".into()))
        );
        command.enabled = false;
        registry.register(command);
        assert_eq!(
            registry.execute("test.echo", None),
            Err(CommandError::Disabled("test.echo".into()))
        );
        assert_eq!(
            registry.execute("nope", None),
            Err(CommandError::NotFound("nope".into()))
        );
    }

    #[test]
    fn labels_include_category() {
        let registry = default_commands();
        assert_eq!(registry.get("undo").unwrap().label(), "Edit: Undo");
    }

    // Phones collapse the menu bar into the command palette, so a command that
    // only lives in a menu is unreachable there.
    #[test]
    fn selection_menu_commands_are_in_the_palette() {
        let registry = default_commands();
        for id in ["selection.cursorUp", "selection.cursorDown"] {
            let command = registry.get(id).expect(id);
            assert_eq!(command.category.as_deref(), Some("Selection"));
        }
        let hits: Vec<&str> = registry
            .palette("cursor")
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert!(hits.contains(&"selection.cursorDown"), "{hits:?}");
        assert!(hits.contains(&"selection.cursorUp"), "{hits:?}");
    }
}
