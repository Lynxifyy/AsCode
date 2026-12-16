//! Project metadata: the workspace file, folder lists and recent projects.
//!
//! VS Code keeps a multi-root setup in `*.code-workspace`. AsCode reads the
//! same shape (`{"folders":[{"path":"…"}],"settings":{}}`) so an existing file
//! works unchanged, and writes `ascode.code-workspace` for its own.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// One root folder of an open workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    /// Name shown in the Explorer header; defaults to the directory name.
    pub name: String,
}

impl Folder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Folder { path, name }
    }
}

/// A workspace on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFile {
    pub folders: Vec<Folder>,
    /// `settings` passes straight through, so a VS Code file keeps its keys.
    pub settings: Value,
}

impl WorkspaceFile {
    pub fn new(folders: Vec<Folder>) -> Self {
        WorkspaceFile {
            folders,
            settings: Value::Object(Default::default()),
        }
    }

    /// Parse the documented shape. `base` resolves relative folder paths, as
    /// VS Code does against the workspace file's directory.
    pub fn parse(text: &str, base: &Path) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let entries = value
            .get("folders")
            .and_then(|folders| folders.as_array())
            .cloned()
            .unwrap_or_default();
        let mut folders = Vec::new();
        for entry in entries {
            let path = entry
                .get("path")
                .and_then(|path| path.as_str())
                .or_else(|| entry.as_str())
                .unwrap_or(".");
            let path = base.join(path);
            let mut folder = Folder::new(path);
            if let Some(name) = entry.get("name").and_then(|name| name.as_str()) {
                folder.name = name.to_string();
            }
            folders.push(folder);
        }
        Ok(WorkspaceFile {
            folders,
            settings: value
                .get("settings")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default())),
        })
    }

    pub fn to_json(&self) -> String {
        let folders: Vec<Value> = self
            .folders
            .iter()
            .map(|folder| {
                serde_json::json!({
                    "path": folder.path.to_string_lossy(),
                    "name": folder.name,
                })
            })
            .collect();
        let value = serde_json::json!({ "folders": folders, "settings": self.settings });
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into())
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        ascode_platform_write(path, self.to_json().as_bytes())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let base = path.parent().unwrap_or(Path::new("."));
        WorkspaceFile::parse(&text, base)
    }
}

fn ascode_platform_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)
}

/// The file name AsCode writes when a project is saved.
pub const WORKSPACE_FILE: &str = "ascode.code-workspace";

/// Open the workspace at `root`: `ascode.code-workspace` if present, else a
/// single-folder workspace rooted at `root`.
pub fn open(root: &Path) -> WorkspaceFile {
    for name in [WORKSPACE_FILE, "vscode.code-workspace"] {
        let path = root.join(name);
        if path.is_file() {
            if let Ok(workspace) = WorkspaceFile::load(&path) {
                if !workspace.folders.is_empty() {
                    return workspace;
                }
            }
        }
    }
    WorkspaceFile::new(vec![Folder::new(root)])
}

/// What the Projects view shows for one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub root: PathBuf,
    pub name: String,
    pub files: usize,
    /// The most common language by file extension, when there is an obvious one.
    pub language: Option<String>,
    pub branch: Option<String>,
    pub has_git: bool,
    pub has_readme: bool,
}

/// Measure a folder. Stops after `max_files` entries so a huge tree on a phone
/// cannot stall the frame.
pub fn describe(root: &Path, max_files: usize) -> ProjectInfo {
    let mut files = 0usize;
    let mut counts: std::collections::HashMap<&'static str, usize> =
        std::collections::HashMap::new();
    collect(root, &mut files, &mut counts, max_files);
    let language = counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(extension, _)| extension.to_string());
    ProjectInfo {
        root: root.to_path_buf(),
        name: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string()),
        files,
        language,
        branch: branch(root),
        has_git: root.join(".git").exists(),
        has_readme: ["README.md", "README", "readme.md"]
            .iter()
            .any(|name| root.join(name).exists()),
    }
}

fn collect(
    path: &Path,
    files: &mut usize,
    counts: &mut std::collections::HashMap<&'static str, usize>,
    limit: usize,
) {
    if *files >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        if *files >= limit {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git"
                | "node_modules"
                | "target"
                | "build"
                | "dist"
                | ".venv"
                | "venv"
                | "__pycache__"
                | ".gradle"
        ) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect(&entry.path(), files, counts, limit);
        } else if kind.is_file() {
            *files += 1;
            if let Some(extension) = language_for_name(&name) {
                *counts.entry(extension).or_insert(0) += 1;
            }
        }
    }
}

fn language_for_name(name: &str) -> Option<&'static str> {
    let extension = name.rsplit('.').next()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "rs" => "Rust",
        "ts" | "tsx" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "py" => "Python",
        "go" => "Go",
        "java" | "kt" => "Java",
        "c" | "h" => "C",
        "cc" | "cpp" | "hpp" => "C++",
        "html" | "htm" => "HTML",
        "css" | "scss" => "CSS",
        "json" => "JSON",
        "toml" => "TOML",
        "yml" | "yaml" => "YAML",
        "md" => "Markdown",
        "sh" | "bash" => "Shell",
        "sql" => "SQL",
        "xml" => "XML",
        _ => return None,
    })
}

/// Read the branch straight out of `.git/HEAD`; no git binary involved.
pub fn branch(root: &Path) -> Option<String> {
    let head = std::fs::read_to_string(root.join(".git/HEAD")).ok()?;
    let head = head.trim();
    head.strip_prefix("ref: refs/heads/").map(str::to_string)
}

/// The folders the user opened before, most recent first.
#[derive(Debug, Clone, Default)]
pub struct RecentProjects {
    entries: Vec<PathBuf>,
    capacity: usize,
}

impl RecentProjects {
    pub fn new(capacity: usize) -> Self {
        RecentProjects {
            entries: Vec::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn from_json(value: Option<&Value>, capacity: usize) -> Self {
        let mut recent = RecentProjects::new(capacity);
        if let Some(items) = value.and_then(Value::as_array) {
            for item in items {
                if let Some(path) = item.as_str() {
                    recent.entries.push(PathBuf::from(path));
                }
            }
        }
        recent.entries.truncate(recent.capacity);
        recent
    }

    pub fn to_json(&self) -> Value {
        Value::Array(
            self.entries
                .iter()
                .map(|path| Value::String(path.to_string_lossy().into_owned()))
                .collect(),
        )
    }

    /// Move `root` to the front. Returns true when the list changed.
    pub fn touch(&mut self, root: &Path) -> bool {
        let root = root.to_path_buf();
        let before = self.entries.clone();
        self.entries.retain(|path| path != &root);
        self.entries.insert(0, root);
        self.entries.truncate(self.capacity);
        self.entries != before
    }

    pub fn remove(&mut self, root: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|path| path != root);
        self.entries.len() != before
    }

    pub fn list(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|path| path.is_dir())
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_file_parses_the_vscode_shape() {
        let text = r#"{
            "folders": [{"path": "web"}, {"path": "/abs/api", "name": "Backend"}],
            "settings": {"editor.tabSize": 2}
        }"#;
        let workspace = WorkspaceFile::parse(text, Path::new("/projects/demo")).unwrap();
        assert_eq!(workspace.folders.len(), 2);
        assert_eq!(workspace.folders[0].path, Path::new("/projects/demo/web"));
        assert_eq!(workspace.folders[0].name, "web");
        assert_eq!(workspace.folders[1].name, "Backend");
        assert_eq!(
            workspace
                .settings
                .get("editor.tabSize")
                .and_then(Value::as_i64),
            Some(2)
        );
    }

    #[test]
    fn workspace_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("ascode-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(WORKSPACE_FILE);
        let workspace = WorkspaceFile::new(vec![Folder::new("/tmp/a"), Folder::new("/tmp/b")]);
        workspace.save(&file).unwrap();
        let loaded = WorkspaceFile::load(&file).unwrap();
        assert_eq!(loaded.folders.len(), 2);
        assert_eq!(loaded.folders[1].path, Path::new("/tmp/b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn describe_counts_languages_and_reads_head() {
        let dir = std::env::temp_dir().join(format!("ascode-desc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "fn a() {}").unwrap();
        std::fs::write(dir.join("src/b.rs"), "fn b() {}").unwrap();
        std::fs::write(dir.join("src/c.py"), "x = 1").unwrap();
        std::fs::write(dir.join("target/junk.rs"), "ignore me").unwrap();
        std::fs::write(dir.join("README.md"), "# demo").unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();

        let info = describe(&dir, 100);
        assert_eq!(info.files, 4);
        assert_eq!(info.language.as_deref(), Some("Rust"));
        assert_eq!(info.branch.as_deref(), Some("feature/x"));
        assert!(info.has_git);
        assert!(info.has_readme);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_projects_are_ordered_and_capped() {
        let base = std::env::temp_dir().join(format!("ascode-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (alpha, beta, gamma) = (base.join("alpha"), base.join("beta"), base.join("gamma"));
        for dir in [&alpha, &beta, &gamma] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut recent = RecentProjects::new(2);
        assert!(recent.touch(&alpha));
        assert!(!recent.touch(&alpha));
        recent.touch(&beta);
        assert_eq!(recent.list(), vec![beta.clone(), alpha.clone()]);
        recent.touch(&gamma);
        assert_eq!(recent.list(), vec![gamma.clone(), beta.clone()], "cap is 2");
        assert!(recent.remove(&gamma));
        assert!(!recent.remove(&gamma));
        assert_eq!(recent.list(), vec![beta]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn open_falls_back_to_the_folder_itself() {
        let dir = std::env::temp_dir().join(format!("ascode-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = open(&dir);
        assert_eq!(workspace.folders.len(), 1);
        assert_eq!(workspace.folders[0].path, dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
