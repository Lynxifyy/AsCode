//! Test discovery without running anything.
//!
//! The Testing view has to list what a workspace *can* test before it knows how
//! to run it, so discovery is a plain source scan: no compiler, no adapter, and
//! it works on a phone where `cargo` may not exist. Running is a separate step
//! that hands a [`CommandSpec`] to the caller.

use std::path::{Path, PathBuf};

/// The test framework a file belongs to, which decides how to run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framework {
    /// `#[test]` inside a Cargo workspace.
    Cargo,
    /// `def test_*` or `unittest.TestCase`.
    Pytest,
    /// `it()` / `test()` in a JavaScript or TypeScript file.
    Jest,
    /// `func TestXxx(t *testing.T)`.
    Go,
    /// `@Test` in a JUnit file.
    JUnit,
}

impl Framework {
    pub fn label(self) -> &'static str {
        match self {
            Framework::Cargo => "cargo test",
            Framework::Pytest => "pytest",
            Framework::Jest => "jest",
            Framework::Go => "go test",
            Framework::JUnit => "maven",
        }
    }
}

/// One test the scanner found in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestItem {
    pub name: String,
    /// 1-based line of the definition, for jumping there.
    pub line: u32,
}

/// Every test in one file, plus how to run that file.
#[derive(Debug, Clone)]
pub struct Suite {
    pub file: PathBuf,
    /// Path relative to the workspace root, for display.
    pub relative: String,
    pub framework: Framework,
    pub items: Vec<TestItem>,
}

impl Suite {
    pub fn name(&self) -> String {
        self.file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.relative.clone())
    }
}

/// A command line to run, ready for `std::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Shown in the Output panel before the process starts.
    pub label: String,
    /// Which dialect the output will be in.
    pub framework: Framework,
}

/// How one test finished, parsed out of the runner's own output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub name: String,
    pub outcome: Outcome,
}

/// Scan `root` for test files and the tests inside them.
///
/// `max_files` bounds the walk so opening a monorepo on a phone cannot hang the
/// UI thread; the caller can raise it.
pub fn discover(root: &Path, max_files: usize) -> Vec<Suite> {
    let mut suites = Vec::new();
    let options = ascode_workspace::TreeOptions {
        max_depth: 12,
        max_entries: max_files,
        excludes: default_excludes(),
    };
    let Ok(tree) = ascode_workspace::file_tree(root, &options) else {
        return suites;
    };
    let mut files = Vec::new();
    collect(&tree, &mut files, max_files);
    for file in files {
        if let Some(suite) = scan_file(root, &file) {
            suites.push(suite);
        }
    }
    suites.sort_by(|a, b| a.relative.cmp(&b.relative));
    suites
}

fn default_excludes() -> Vec<String> {
    [
        "**/target/**",
        "**/node_modules/**",
        "**/.git/**",
        "**/build/**",
        "**/dist/**",
        "**/.venv/**",
        "**/venv/**",
        "**/__pycache__/**",
    ]
    .iter()
    .map(|pattern| pattern.to_string())
    .collect()
}

fn collect(entry: &ascode_workspace::TreeEntry, out: &mut Vec<PathBuf>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if entry.is_dir {
        for child in &entry.children {
            collect(child, out, limit);
        }
    } else {
        out.push(entry.path.clone());
    }
}

/// Read one file and pull the tests out of it.
pub fn scan_file(root: &Path, path: &Path) -> Option<Suite> {
    let framework = framework_for(path)?;
    let text = std::fs::read_to_string(path).ok()?;
    let items = match framework {
        Framework::Cargo => rust_tests(&text),
        Framework::Pytest => python_tests(&text),
        Framework::Jest => jest_tests(&text),
        Framework::Go => go_tests(&text),
        Framework::JUnit => junit_tests(&text),
    };
    if items.is_empty() {
        return None;
    }
    let relative = path
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
    Some(Suite {
        file: path.to_path_buf(),
        relative,
        framework,
        items,
    })
}

fn framework_for(path: &Path) -> Option<Framework> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let ext = name.rsplit('.').next().unwrap_or("");
    match ext {
        "rs" => Some(Framework::Cargo),
        "py" => Some(Framework::Pytest),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => Some(Framework::Jest),
        "go" => Some(Framework::Go),
        "java" | "kt" => Some(Framework::JUnit),
        _ => None,
    }
}

/// `#[test]` / `#[tokio::test]` on the line above `fn name(`.
pub fn rust_tests(text: &str) -> Vec<TestItem> {
    let mut items = Vec::new();
    let mut pending_attribute = false;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[") && trimmed.contains("test") && trimmed.ends_with(']') {
            pending_attribute = true;
            continue;
        }
        if pending_attribute {
            if let Some(name) = fn_name(trimmed) {
                items.push(TestItem {
                    name,
                    line: index as u32 + 1,
                });
                pending_attribute = false;
                continue;
            }
            // Further attributes (`#[ignore]`, `#[should_panic]`) belong to the
            // same test; only real code ends the run.
            if !trimmed.starts_with("#[") && !trimmed.starts_with("//") && !trimmed.is_empty() {
                pending_attribute = false;
            }
        }
    }
    items
}

fn fn_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix("pub ").unwrap_or(line);
    let rest = rest
        .strip_prefix("async ")
        .or_else(|| rest.strip_prefix("const "))
        .unwrap_or(rest);
    let rest = rest.strip_prefix("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// `def test_foo(`, `async def test_foo(`, or any method of a `TestCase`
/// class (`in_case` tracks the enclosing class, which Python only expresses
/// through indentation).
pub fn python_tests(text: &str) -> Vec<TestItem> {
    let mut items = Vec::new();
    let mut class_indent: Option<usize> = None;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(limit) = class_indent {
            if indent <= limit {
                class_indent = None;
            }
        }
        if trimmed.starts_with("class ") {
            if trimmed.contains("TestCase") {
                class_indent = Some(indent);
            }
            continue;
        }
        let def = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "));
        let Some(rest) = def else { continue };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let in_case = class_indent.is_some();
        if name.starts_with("test") || in_case {
            items.push(TestItem {
                name,
                line: index as u32 + 1,
            });
        }
    }
    items
}

/// `it('name')`, `test("name")`, `it.each(...)` is skipped: it has no plain name.
pub fn jest_tests(text: &str) -> Vec<TestItem> {
    let mut items = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        for prefix in ["it(", "test("] {
            let Some(rest) = trimmed.strip_prefix(prefix) else {
                continue;
            };
            let rest = rest.trim_start();
            let quote = rest.chars().next();
            let Some(quote) = quote.filter(|c| *c == '\'' || *c == '"' || *c == '`') else {
                continue;
            };
            let body: String = rest[1..].chars().take_while(|c| *c != quote).collect();
            if !body.is_empty() {
                items.push(TestItem {
                    name: body,
                    line: index as u32 + 1,
                });
            }
        }
    }
    items
}

/// `func TestFoo(t *testing.T)` and benchmarks.
pub fn go_tests(text: &str) -> Vec<TestItem> {
    let mut items = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("func ") else {
            continue;
        };
        if !rest.starts_with("Test") && !rest.starts_with("Benchmark") {
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        items.push(TestItem {
            name,
            line: index as u32 + 1,
        });
    }
    items
}

/// `@Test` on the line above a method.
pub fn junit_tests(text: &str) -> Vec<TestItem> {
    let mut items = Vec::new();
    let mut pending = false;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed == "@Test" || trimmed.starts_with("@Test(") || trimmed == "@ParameterizedTest" {
            pending = true;
            continue;
        }
        if pending {
            if let Some(name) = method_name(trimmed) {
                items.push(TestItem {
                    name,
                    line: index as u32 + 1,
                });
                pending = false;
            } else if !trimmed.is_empty() && !trimmed.starts_with("//") {
                pending = false;
            }
        }
    }
    items
}

fn method_name(line: &str) -> Option<String> {
    let open = line.find('(')?;
    let head = &line[..open];
    let name: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (!name.is_empty() && head.contains(' ')).then_some(name)
}

/// The command that runs one suite (or every test in the workspace).
///
/// `root` is the workspace folder; the returned command is spawned as-is, so a
/// missing tool shows up as a spawn error the UI can report.
pub fn command_for(root: &Path, suite: Option<&Suite>) -> Option<CommandSpec> {
    let suite = suite?;
    let relative = PathBuf::from(&suite.relative);
    let spec = match suite.framework {
        Framework::Cargo => CommandSpec {
            program: "cargo".into(),
            args: cargo_test_args(root, &suite.file),
            cwd: cargo_package_dir(root, &suite.file),
            label: format!("cargo test ({})", suite.name()),
            framework: Framework::Cargo,
        },
        Framework::Pytest => CommandSpec {
            program: "python3".into(),
            args: vec![
                "-m".into(),
                "pytest".into(),
                relative.to_string_lossy().into_owned(),
                "-v".into(),
                "--tb=short".into(),
            ],
            cwd: root.to_path_buf(),
            label: format!("pytest {}", suite.relative),
            framework: Framework::Pytest,
        },
        Framework::Jest => CommandSpec {
            program: "npx".into(),
            args: vec![
                "jest".into(),
                relative.to_string_lossy().into_owned(),
                "--verbose".into(),
            ],
            cwd: root.to_path_buf(),
            label: format!("jest {}", suite.relative),
            framework: Framework::Jest,
        },
        Framework::Go => CommandSpec {
            program: "go".into(),
            args: vec!["test".into(), "-v".into(), package_dir(&relative)],
            cwd: root.to_path_buf(),
            label: format!("go test {}", package_dir(&relative)),
            framework: Framework::Go,
        },
        Framework::JUnit => CommandSpec {
            program: "mvn".into(),
            args: vec![
                "-q".into(),
                format!("-Dtest={}", strip_extension(&suite.name())),
                "test".into(),
            ],
            cwd: root.to_path_buf(),
            label: format!("mvn -Dtest={} test", strip_extension(&suite.name())),
            framework: Framework::JUnit,
        },
    };
    Some(spec)
}

/// The commands "Run All" issues for a workspace: one per build system found,
/// so a repo with Rust and Python tests runs both without listing every file.
pub fn workspace_commands(root: &Path) -> Vec<CommandSpec> {
    let mut commands = Vec::new();
    if root.join("Cargo.toml").exists() {
        commands.push(CommandSpec {
            program: "cargo".into(),
            args: vec!["test".into()],
            cwd: root.to_path_buf(),
            label: "cargo test (workspace)".into(),
            framework: Framework::Cargo,
        });
    }
    if root.join("package.json").exists() {
        commands.push(CommandSpec {
            program: "npm".into(),
            args: vec!["test".into(), "--".into(), "--verbose".into()],
            cwd: root.to_path_buf(),
            label: "npm test".into(),
            framework: Framework::Jest,
        });
    }
    let has_python_tests = root.join("pytest.ini").exists()
        || root.join("pyproject.toml").exists()
        || root.join("tests").is_dir();
    if has_python_tests {
        commands.push(CommandSpec {
            program: "python3".into(),
            args: vec![
                "-m".into(),
                "pytest".into(),
                "-v".into(),
                "--tb=short".into(),
            ],
            cwd: root.to_path_buf(),
            label: "pytest".into(),
            framework: Framework::Pytest,
        });
    }
    if root.join("go.mod").exists() {
        commands.push(CommandSpec {
            program: "go".into(),
            args: vec!["test".into(), "./...".into(), "-v".into()],
            cwd: root.to_path_buf(),
            label: "go test ./...".into(),
            framework: Framework::Go,
        });
    }
    commands
}

fn cargo_package_dir(root: &Path, file: &Path) -> PathBuf {
    let mut dir = file.parent().unwrap_or(root).to_path_buf();
    while !dir.join("Cargo.toml").exists() {
        match dir.parent() {
            Some(parent) if parent.starts_with(root) => dir = parent.to_path_buf(),
            _ => return root.to_path_buf(),
        }
    }
    dir
}

fn cargo_test_args(root: &Path, file: &Path) -> Vec<String> {
    let package_dir = cargo_package_dir(root, file);
    let manifest = package_dir.join("Cargo.toml");
    let mut args = vec!["test".to_string()];
    if manifest.exists() {
        args.push("--manifest-path".into());
        args.push(manifest.to_string_lossy().into_owned());
    }
    // A file under `tests/` is its own integration test binary; anything else
    // needs its name to narrow the filter.
    let name = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let is_integration = file
        .parent()
        .map(|parent| parent.ends_with("tests"))
        .unwrap_or(false);
    if is_integration {
        args.push("--test".into());
        args.push(name);
    } else if !name.is_empty() && name != "lib" && name != "main" {
        args.push(name);
    }
    args
}

fn package_dir(relative: &Path) -> String {
    let parent = relative.parent().unwrap_or(Path::new("."));
    let text = parent.to_string_lossy().into_owned();
    if text.is_empty() {
        ".".into()
    } else {
        format!("./{text}")
    }
}

fn strip_extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(name)
        .to_string()
}

/// Turn a runner's output into per-test results.
///
/// Every framework prints its own dialect, so each is parsed on its own terms
/// and anything unrecognised is simply left out of the list.
pub fn parse_output(framework: Framework, output: &str) -> Vec<TestResult> {
    let mut results = Vec::new();
    match framework {
        Framework::Cargo => {
            // `test some::path ... ok` / `... FAILED` / `... ignored`
            for line in output.lines() {
                let trimmed = line.trim();
                let Some(rest) = trimmed.strip_prefix("test ") else {
                    continue;
                };
                let Some((name, tail)) = rest.rsplit_once(" ... ") else {
                    continue;
                };
                let outcome = if tail.starts_with("ok") {
                    Outcome::Passed
                } else if tail.starts_with("FAILED") {
                    Outcome::Failed
                } else if tail.starts_with("ignored") {
                    Outcome::Ignored
                } else {
                    continue;
                };
                results.push(TestResult {
                    name: name.to_string(),
                    outcome,
                });
            }
        }
        Framework::Pytest => {
            // `tests/test_x.py::test_y PASSED`
            for line in output.lines() {
                let trimmed = line.trim();
                let Some((name, tail)) = trimmed.rsplit_once(' ') else {
                    continue;
                };
                let outcome = if tail.contains("PASSED") {
                    Outcome::Passed
                } else if tail.contains("FAILED") || tail.contains("ERROR") {
                    Outcome::Failed
                } else if tail.contains("SKIPPED") {
                    Outcome::Ignored
                } else {
                    continue;
                };
                let name = name.rsplit("::").next().unwrap_or(name);
                results.push(TestResult {
                    name: name.to_string(),
                    outcome,
                });
            }
        }
        Framework::Jest => {
            // `✓ renders the list (12 ms)` / `✕ fails loudly`
            for line in output.lines() {
                let trimmed = line.trim();
                let (outcome, rest) = if let Some(rest) = trimmed.strip_prefix("✓") {
                    (Outcome::Passed, rest)
                } else if let Some(rest) = trimmed.strip_prefix("✕") {
                    (Outcome::Failed, rest)
                } else if let Some(rest) = trimmed.strip_prefix("○") {
                    (Outcome::Ignored, rest)
                } else {
                    continue;
                };
                let rest = rest.trim();
                let name = match rest.rsplit_once(" (") {
                    Some((name, _)) => name.trim(),
                    None => rest,
                };
                results.push(TestResult {
                    name: name.to_string(),
                    outcome,
                });
            }
        }
        Framework::Go => {
            // `--- PASS: TestFoo (0.00s)`
            for line in output.lines() {
                let trimmed = line.trim();
                let rest = trimmed
                    .strip_prefix("--- PASS: ")
                    .map(|rest| (Outcome::Passed, rest))
                    .or_else(|| {
                        trimmed
                            .strip_prefix("--- FAIL: ")
                            .map(|rest| (Outcome::Failed, rest))
                    })
                    .or_else(|| {
                        trimmed
                            .strip_prefix("--- SKIP: ")
                            .map(|rest| (Outcome::Ignored, rest))
                    });
                let Some((outcome, rest)) = rest else {
                    continue;
                };
                let name = rest.split_whitespace().next().unwrap_or(rest);
                results.push(TestResult {
                    name: name.to_string(),
                    outcome,
                });
            }
        }
        Framework::JUnit => {
            // Surefire's `Tests run: 3, Failures: 0` carries no names; the
            // per-test lines look like `[INFO] Running com.example.FooTest`.
            for line in output.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("[INFO] Running ") {
                    results.push(TestResult {
                        name: rest.to_string(),
                        outcome: Outcome::Passed,
                    });
                }
                if trimmed.starts_with("[ERROR] Failures:") || trimmed.starts_with("Tests run:") {
                    continue;
                }
            }
        }
    }
    results
}

/// True when the runner for this framework is installed.
pub fn runner_available(framework: Framework) -> bool {
    let (program, probe_args) = match framework {
        Framework::Cargo => ("cargo", ["--version"].as_slice()),
        Framework::Pytest => ("python3", ["-m", "pytest", "--version"].as_slice()),
        Framework::Jest => ("npx", ["--version"].as_slice()),
        Framework::Go => ("go", ["version"].as_slice()),
        Framework::JUnit => ("mvn", ["-v"].as_slice()),
    };
    std::process::Command::new(program)
        .args(probe_args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}
