//! Extension model and host.
//!
//! AsCode reads VS Code-style `package.json` manifests so existing extensions
//! can be described, but executes them in a sandboxed process that speaks a
//! small JSON-RPC protocol over stdio instead of running in-process Node.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtError {
    Io(String),
    Parse(String),
    NotInstalled(String),
}

impl std::fmt::Display for ExtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtError::Io(m) => write!(f, "io error: {m}"),
            ExtError::Parse(m) => write!(f, "manifest error: {m}"),
            ExtError::NotInstalled(m) => write!(f, "extension not installed: {m}"),
        }
    }
}

impl std::error::Error for ExtError {}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Engines {
    #[serde(default)]
    pub ascode: Option<String>,
    #[serde(default)]
    pub vscode: Option<String>,
}

pub mod runtime;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ContributedCommand {
    pub command: String,
    pub title: String,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ContributedLanguage {
    pub id: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Contributes {
    #[serde(default)]
    pub commands: Vec<ContributedCommand>,
    #[serde(default)]
    pub languages: Vec<ContributedLanguage>,
    #[serde(default)]
    pub keybindings: Vec<ContributedKeybinding>,
    #[serde(default)]
    pub snippets: Vec<ContributedPath>,
    #[serde(default)]
    pub themes: Vec<ContributedPath>,
}

/// A key an extension wants bound to one of its commands.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ContributedKeybinding {
    pub key: String,
    pub command: String,
    #[serde(default)]
    pub when: String,
}

/// A contribution that only names a file inside the extension.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ContributedPath {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default, alias = "activationEvents")]
    pub activation_events: Vec<String>,
    #[serde(default)]
    pub engines: Engines,
    #[serde(default)]
    pub contributes: Contributes,
}

impl ExtensionManifest {
    pub fn from_json(text: &str) -> Result<Self, ExtError> {
        serde_json::from_str(text).map_err(|e| ExtError::Parse(e.to_string()))
    }

    pub fn id(&self) -> String {
        if self.publisher.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.publisher, self.name)
        }
    }

    pub fn label(&self) -> String {
        self.display_name
            .clone()
            .unwrap_or_else(|| self.name.clone())
    }

    /// Extensions that declare no activation events activate at startup,
    /// matching the post-1.74 VS Code default.
    pub fn activates_on(&self, trigger: &ActivationTrigger) -> bool {
        if self.activation_events.is_empty() {
            return matches!(trigger, ActivationTrigger::Startup | ActivationTrigger::Any);
        }
        self.activation_events
            .iter()
            .any(|event| event_matches(event, trigger))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationTrigger {
    Startup,
    Command(String),
    Language(String),
    FileScheme(String),
    View(String),
    Any,
}

fn event_matches(event: &str, trigger: &ActivationTrigger) -> bool {
    match trigger {
        ActivationTrigger::Any => true,
        ActivationTrigger::Startup => {
            matches!(event, "*" | "onStartupFinished" | "workspaceContains:**/*")
        }
        ActivationTrigger::Command(command) => {
            event == "*" || event == format!("onCommand:{command}")
        }
        ActivationTrigger::Language(language) => {
            event == "*" || event == format!("onLanguage:{language}")
        }
        ActivationTrigger::FileScheme(scheme) => {
            event == "*" || event == format!("onFileSystem:{scheme}")
        }
        ActivationTrigger::View(view) => event == "*" || event == format!("onView:{view}"),
    }
}

#[derive(Debug, Clone)]
pub struct InstalledExtension {
    pub root: PathBuf,
    pub manifest: ExtensionManifest,
}

impl InstalledExtension {
    pub fn main_path(&self) -> Option<PathBuf> {
        self.manifest.main.as_ref().map(|main| self.root.join(main))
    }
}

pub fn load_manifest(path: &Path) -> Result<ExtensionManifest, ExtError> {
    let text = std::fs::read_to_string(path).map_err(|e| ExtError::Io(e.to_string()))?;
    ExtensionManifest::from_json(&text)
}

/// Scan `<dir>/<extension>/package.json`, ignoring malformed entries.
pub fn scan(dir: &Path) -> Vec<InstalledExtension> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut extensions = Vec::new();
    for entry in entries.flatten() {
        let root = entry.path();
        let manifest_path = root.join("package.json");
        if !manifest_path.is_file() {
            continue;
        }
        if let Ok(manifest) = load_manifest(&manifest_path) {
            extensions.push(InstalledExtension { root, manifest });
        }
    }
    extensions.sort_by_key(|e| e.manifest.id());
    extensions
}

/// Install a `.vsix` package: a zip whose payload lives under `extension/`.
/// The package is unpacked into `<dir>/<publisher>.<name>-<version>/`, the same
/// layout `scan` reads back.
pub fn install_vsix(vsix: &Path, dir: &Path) -> Result<InstalledExtension, ExtError> {
    use std::io::Read;

    let file = std::fs::File::open(vsix).map_err(|e| ExtError::Io(e.to_string()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| ExtError::Parse(format!("{vsix:?}: {e}")))?;

    let manifest = {
        let mut entry = archive
            .by_name("extension/package.json")
            .map_err(|_| ExtError::Parse("the package has no extension/package.json".into()))?;
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .map_err(|e| ExtError::Io(e.to_string()))?;
        ExtensionManifest::from_json(&text)?
    };

    let version = if manifest.version.is_empty() {
        "0.0.0".to_string()
    } else {
        manifest.version.clone()
    };
    let root = dir.join(format!("{}-{version}", manifest.id()));
    std::fs::create_dir_all(&root).map_err(|e| ExtError::Io(e.to_string()))?;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| ExtError::Parse(e.to_string()))?;
        let Some(path) = entry.enclosed_name() else {
            continue;
        };
        let Ok(relative) = path.strip_prefix("extension") else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = root.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| ExtError::Io(e.to_string()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ExtError::Io(e.to_string()))?;
        }
        let mut out = std::fs::File::create(&target).map_err(|e| ExtError::Io(e.to_string()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| ExtError::Io(e.to_string()))?;
    }

    Ok(InstalledExtension { root, manifest })
}

#[derive(Debug, Default)]
pub struct Host {
    extensions: Vec<InstalledExtension>,
    activated: BTreeSet<String>,
}

impl Host {
    pub fn new(extensions: Vec<InstalledExtension>) -> Self {
        Host {
            extensions,
            activated: BTreeSet::new(),
        }
    }

    pub fn from_dir(dir: &Path) -> Self {
        Host::new(scan(dir))
    }

    pub fn extensions(&self) -> &[InstalledExtension] {
        &self.extensions
    }

    pub fn is_activated(&self, id: &str) -> bool {
        self.activated.contains(id)
    }

    pub fn activated(&self) -> Vec<&str> {
        self.activated.iter().map(|s| s.as_str()).collect()
    }

    /// Activate every extension that matches `trigger`, returning them once.
    pub fn activate(&mut self, trigger: &ActivationTrigger) -> Vec<InstalledExtension> {
        let mut out = Vec::new();
        for extension in &self.extensions {
            let id = extension.manifest.id();
            if self.activated.contains(&id) {
                continue;
            }
            if extension.manifest.activates_on(trigger) {
                self.activated.insert(id);
                out.push(extension.clone());
            }
        }
        out
    }

    /// Contributed commands as `(command id, title)` pairs.
    pub fn contributed_commands(&self) -> Vec<(String, String)> {
        self.extensions
            .iter()
            .flat_map(|e| {
                e.manifest
                    .contributes
                    .commands
                    .iter()
                    .map(|c| (c.command.clone(), c.title.clone()))
            })
            .collect()
    }

    pub fn for_language(&self, language: &str) -> Vec<&InstalledExtension> {
        self.extensions
            .iter()
            .filter(|e| {
                e.manifest
                    .contributes
                    .languages
                    .iter()
                    .any(|l| l.id == language)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "name": "rust-tools",
        "publisher": "ascode",
        "version": "1.2.3",
        "displayName": "Rust Tools",
        "main": "./out/extension.js",
        "activationEvents": ["onLanguage:rust", "onCommand:rust-analyzer.run"],
        "engines": { "vscode": "^1.80.0", "ascode": "^0.1.0" },
        "contributes": {
            "commands": [{ "command": "rust-analyzer.run", "title": "Run", "category": "Rust" }],
            "languages": [{ "id": "rust", "aliases": ["Rust"], "extensions": [".rs"] }]
        }
    }"#;

    #[test]
    fn manifest_parses_contributes() {
        let manifest = ExtensionManifest::from_json(MANIFEST).unwrap();
        assert_eq!(manifest.id(), "ascode.rust-tools");
        assert_eq!(manifest.label(), "Rust Tools");
        assert_eq!(manifest.engines.ascode.as_deref(), Some("^0.1.0"));
        assert_eq!(
            manifest.contributes.commands[0].command,
            "rust-analyzer.run"
        );
        assert_eq!(manifest.contributes.languages[0].extensions, vec![".rs"]);
    }

    #[test]
    fn activation_events_match_triggers() {
        let manifest = ExtensionManifest::from_json(MANIFEST).unwrap();
        assert!(manifest.activates_on(&ActivationTrigger::Language("rust".into())));
        assert!(manifest.activates_on(&ActivationTrigger::Command("rust-analyzer.run".into())));
        assert!(!manifest.activates_on(&ActivationTrigger::Language("python".into())));
        assert!(!manifest.activates_on(&ActivationTrigger::Startup));
    }

    #[test]
    fn empty_activation_events_activate_at_startup() {
        let manifest = ExtensionManifest::from_json(r#"{ "name": "quiet" }"#).unwrap();
        assert!(manifest.activates_on(&ActivationTrigger::Startup));
        assert!(!manifest.activates_on(&ActivationTrigger::Command("x".into())));
    }

    #[test]
    fn host_scans_directory_and_activates_once() {
        let dir = std::env::temp_dir().join(format!("ascode-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rust-tools")).unwrap();
        std::fs::write(dir.join("rust-tools/package.json"), MANIFEST).unwrap();
        std::fs::create_dir_all(dir.join("broken")).unwrap();
        std::fs::write(dir.join("broken/package.json"), "{ not json").unwrap();

        let mut host = Host::from_dir(&dir);
        assert_eq!(host.extensions().len(), 1);
        assert_eq!(host.contributed_commands().len(), 1);
        assert_eq!(host.for_language("rust").len(), 1);

        let first = host.activate(&ActivationTrigger::Language("rust".into()));
        assert_eq!(first.len(), 1);
        let second = host.activate(&ActivationTrigger::Language("rust".into()));
        assert!(second.is_empty());
        assert!(host.is_activated("ascode.rust-tools"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn main_path_is_relative_to_extension_root() {
        let manifest = ExtensionManifest::from_json(MANIFEST).unwrap();
        let ext = InstalledExtension {
            root: PathBuf::from("/ext"),
            manifest,
        };
        assert_eq!(
            ext.main_path(),
            Some(PathBuf::from("/ext/./out/extension.js"))
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ascode-ext-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_vsix(path: &Path, entries: &[(&str, &str)]) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn installs_a_vsix_package_and_scan_finds_it() {
        let base = scratch("install");
        let vsix = base.join("demo.vsix");
        write_vsix(
            &vsix,
            &[
                (
                    "extension/package.json",
                    r#"{"name":"demo","publisher":"acme","version":"1.2.3",
                        "contributes":{"commands":[{"command":"demo.run","title":"Run Demo"}]}}"#,
                ),
                ("extension/out/extension.js", "exports.activate = () => {};"),
            ],
        );
        let dir = base.join("extensions");
        std::fs::create_dir_all(&dir).unwrap();

        let installed = install_vsix(&vsix, &dir).unwrap();
        assert_eq!(installed.manifest.id(), "acme.demo");
        assert!(installed.root.ends_with("acme.demo-1.2.3"));
        assert!(installed.root.join("out/extension.js").is_file());

        let scanned = scan(&dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(
            scanned[0].manifest.contributes.commands[0].command,
            "demo.run"
        );
        assert!(Host::new(scanned)
            .contributed_commands()
            .iter()
            .any(|(id, _)| id == "demo.run"));
    }

    #[test]
    fn refuses_a_package_without_a_manifest() {
        let base = scratch("no-manifest");
        let vsix = base.join("broken.vsix");
        write_vsix(&vsix, &[("readme.md", "not an extension")]);
        let dir = base.join("extensions");
        std::fs::create_dir_all(&dir).unwrap();
        let error = install_vsix(&vsix, &dir).unwrap_err();
        assert!(matches!(error, ExtError::Parse(_)));
        assert!(scan(&dir).is_empty());
    }

    #[test]
    fn install_keeps_the_payload_inside_the_extension_folder() {
        let base = scratch("escape");
        let vsix = base.join("escape.vsix");
        write_vsix(
            &vsix,
            &[
                (
                    "extension/package.json",
                    r#"{"name":"escape","version":"1.0.0"}"#,
                ),
                ("other/file.txt", "outside the payload"),
            ],
        );
        let dir = base.join("extensions");
        std::fs::create_dir_all(&dir).unwrap();
        let installed = install_vsix(&vsix, &dir).unwrap();
        assert!(!installed.root.join("file.txt").exists());
        assert!(!dir.join("file.txt").exists());
    }
}

#[cfg(test)]
mod keybinding_tests {
    use super::*;

    #[test]
    fn a_manifest_carries_keybindings_snippets_and_themes() {
        let manifest: ExtensionManifest = serde_json::from_str(
            r#"{
                "name": "demo", "version": "1.0.0",
                "contributes": {
                    "keybindings": [
                        { "key": "ctrl+alt+d", "command": "demo.do", "when": "editorFocus" },
                        { "key": "ctrl+alt+e", "command": "demo.other" }
                    ],
                    "snippets": [{ "language": "rust", "path": "./snippets/rust.json" }],
                    "themes": [{ "label": "Demo Dark", "path": "./themes/dark.json" }]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(manifest.contributes.keybindings.len(), 2);
        assert_eq!(manifest.contributes.keybindings[0].key, "ctrl+alt+d");
        assert_eq!(manifest.contributes.keybindings[0].when, "editorFocus");
        assert_eq!(manifest.contributes.keybindings[1].when, "");
        assert_eq!(
            manifest.contributes.snippets[0].language.as_deref(),
            Some("rust")
        );
        assert_eq!(
            manifest.contributes.themes[0].label.as_deref(),
            Some("Demo Dark")
        );
    }
}
