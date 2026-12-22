//! The tools the agent may call, and the sandbox that keeps them in the
//! workspace.
//!
//! Every path argument is resolved against the workspace root and anything that
//! escapes it is refused before a file is touched. Tools that change the disk or
//! run a command are marked sensitive so the UI can ask first.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ascode_workspace::{glob_match, search, SearchOptions};
use serde_json::{json, Value};

use crate::message::ToolCall;

/// One tool result, already truncated to something a model can read.
#[derive(Clone, Debug)]
pub struct ToolOutcome {
    pub output: String,
    pub error: bool,
}

impl ToolOutcome {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: truncate(&output.into(), MAX_OUTPUT),
            error: false,
        }
    }

    pub fn failed(output: impl Into<String>) -> Self {
        Self {
            output: truncate(&output.into(), MAX_OUTPUT),
            error: true,
        }
    }
}

pub const MAX_OUTPUT: usize = 30_000;

pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "read",
            description: "Read a text file with line numbers. Use offset and limit for large files.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string", "description": "Path relative to the workspace root"},
                    "offset": {"type": "integer", "description": "1-based first line"},
                    "limit": {"type": "integer", "description": "Maximum lines, default 2000"}
                },
                "required": ["file_path"]
            }),
        },
        ToolSpec {
            name: "write",
            description: "Create or overwrite a file with the given content.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["file_path", "content"]
            }),
        },
        ToolSpec {
            name: "edit",
            description: "Replace an exact string in a file. old_string must appear exactly once unless replace_all is true.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"}
                },
                "required": ["file_path", "old_string", "new_string"]
            }),
        },
        ToolSpec {
            name: "ls",
            description: "List a directory as a tree.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Directory, defaults to the workspace root"},
                    "depth": {"type": "integer", "description": "Maximum depth, default 2"}
                }
            }),
        },
        ToolSpec {
            name: "glob",
            description: "Find files by glob pattern, for example **/*.rs.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Directory to search, defaults to the workspace root"}
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "grep",
            description: "Search file contents and return path:line:text.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Text or regular expression"},
                    "path": {"type": "string"},
                    "include": {"type": "string", "description": "Optional glob filter such as *.rs"},
                    "case_sensitive": {"type": "boolean"},
                    "regex": {"type": "boolean", "description": "Treat pattern as a regular expression"}
                },
                "required": ["pattern"]
            }),
        },
        ToolSpec {
            name: "bash",
            description: "Run a shell command inside the workspace and return its combined output. Use it for builds, tests and git.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer", "description": "Seconds, default 120, max 600"}
                },
                "required": ["command"]
            }),
        },
    ]
}

/// The tool section of the system prompt, for models without native tool calls.
pub fn prompt_catalog() -> String {
    let mut out = String::new();
    for spec in specs() {
        out.push_str(&format!("- `{}`: {}\n", spec.name, spec.description));
        if let Some(required) = spec
            .parameters
            .get("required")
            .and_then(|value| value.as_array())
        {
            let names: Vec<&str> = required.iter().filter_map(|v| v.as_str()).collect();
            out.push_str(&format!("  required: {}\n", names.join(", ")));
        }
    }
    out
}

/// Tools that touch the disk or run a command; the UI asks before these run.
pub fn is_sensitive(name: &str) -> bool {
    matches!(name, "bash" | "write" | "edit")
}

/// The OpenAI `tools` array, built from [`specs`].
pub fn tool_schema() -> Value {
    Value::Array(
        specs()
            .into_iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.parameters,
                    }
                })
            })
            .collect(),
    )
}

/// Drop `.` components and fold `..` without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a tool path inside `root`, refusing anything that escapes it.
///
/// The root is normalized the same way, so a root of `.` still contains
/// `src/main.rs` while `../outside` is refused.
pub fn resolve(root: &Path, path: &str) -> Result<PathBuf, String> {
    let root = normalize(root);
    let candidate = Path::new(path);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                if !out.pop() {
                    return Err(format!("{path} escapes the workspace"));
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if !out.starts_with(&root) {
        return Err(format!("{path} is outside the workspace"));
    }
    Ok(out)
}

fn arg_str<'a>(call: &'a ToolCall, key: &str) -> Result<&'a str, ToolOutcome> {
    call.arguments
        .get(key)
        .and_then(|value| value.as_str())
        .ok_or_else(|| ToolOutcome::failed(format!("{} needs a string `{key}`", call.name)))
}

fn arg_u32(call: &ToolCall, key: &str, default: u32) -> u32 {
    call.arguments
        .get(key)
        .and_then(|value| value.as_u64())
        .map(|value| value.min(u32::MAX as u64) as u32)
        .unwrap_or(default)
}

pub fn execute(root: &Path, call: &ToolCall) -> ToolOutcome {
    match call.name.as_str() {
        "read" => read(root, call),
        "write" => write(root, call),
        "edit" => edit(root, call),
        "ls" => ls(root, call),
        "glob" => glob(root, call),
        "grep" => grep(root, call),
        "bash" => bash(root, call),
        other => ToolOutcome::failed(format!("unknown tool `{other}`")),
    }
}

fn read(root: &Path, call: &ToolCall) -> ToolOutcome {
    let path = match arg_str(call, "file_path")
        .and_then(|p| resolve(root, p).map_err(ToolOutcome::failed))
    {
        Ok(path) => path,
        Err(outcome) => return outcome,
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return ToolOutcome::failed(format!("{}: {error}", path.display())),
    };
    let offset = arg_u32(call, "offset", 1).max(1) as usize;
    let limit = arg_u32(call, "limit", 2000) as usize;
    let mut out = String::new();
    for (index, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        out.push_str(&format!("{:>6}\t{line}\n", index + 1));
    }
    if out.is_empty() {
        out.push_str("(empty)\n");
    }
    ToolOutcome::ok(out)
}

fn write(root: &Path, call: &ToolCall) -> ToolOutcome {
    let path = match arg_str(call, "file_path")
        .and_then(|p| resolve(root, p).map_err(ToolOutcome::failed))
    {
        Ok(path) => path,
        Err(outcome) => return outcome,
    };
    let content = match arg_str(call, "content") {
        Ok(content) => content,
        Err(outcome) => return outcome,
    };
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            return ToolOutcome::failed(format!("{}: {error}", parent.display()));
        }
    }
    match std::fs::write(&path, content) {
        Ok(()) => ToolOutcome::ok(format!(
            "wrote {} ({} bytes)",
            path.display(),
            content.len()
        )),
        Err(error) => ToolOutcome::failed(format!("{}: {error}", path.display())),
    }
}

fn edit(root: &Path, call: &ToolCall) -> ToolOutcome {
    let path = match arg_str(call, "file_path")
        .and_then(|p| resolve(root, p).map_err(ToolOutcome::failed))
    {
        Ok(path) => path,
        Err(outcome) => return outcome,
    };
    let old = match arg_str(call, "old_string") {
        Ok(old) => old,
        Err(outcome) => return outcome,
    };
    let new = match arg_str(call, "new_string") {
        Ok(new) => new,
        Err(outcome) => return outcome,
    };
    if old.is_empty() {
        return ToolOutcome::failed("old_string must not be empty");
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return ToolOutcome::failed(format!("{}: {error}", path.display())),
    };
    let replace_all = call
        .arguments
        .get("replace_all")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let matches = text.matches(old).count();
    if matches == 0 {
        return ToolOutcome::failed(format!("`old_string` was not found in {}", path.display()));
    }
    if matches > 1 && !replace_all {
        return ToolOutcome::failed(format!(
            "`old_string` appears {matches} times in {}; add context or set replace_all",
            path.display()
        ));
    }
    let updated = if replace_all {
        text.replace(old, new)
    } else {
        text.replacen(old, new, 1)
    };
    match std::fs::write(&path, updated) {
        Ok(()) => ToolOutcome::ok(format!(
            "edited {} ({matches} replacement(s))",
            path.display()
        )),
        Err(error) => ToolOutcome::failed(format!("{}: {error}", path.display())),
    }
}

fn ls(root: &Path, call: &ToolCall) -> ToolOutcome {
    let path = match resolve(
        root,
        call.arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("."),
    ) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::failed(error),
    };
    let depth = arg_u32(call, "depth", 2).min(4);
    let mut out = String::new();
    walk_tree(&path, depth, 0, &mut out);
    if out.is_empty() {
        out.push_str("(empty)\n");
    }
    ToolOutcome::ok(out)
}

fn walk_tree(dir: &Path, depth: u32, level: u32, out: &mut String) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    names.sort();
    for path in names {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if matches!(
            name.as_str(),
            ".git" | "target" | "node_modules" | "build" | ".gradle"
        ) {
            continue;
        }
        let is_dir = path.is_dir();
        out.push_str(&format!(
            "{}{}{}\n",
            "  ".repeat(level as usize),
            name,
            if is_dir { "/" } else { "" }
        ));
        if is_dir && level + 1 < depth {
            walk_tree(&path, depth, level + 1, out);
        }
    }
}

fn glob(root: &Path, call: &ToolCall) -> ToolOutcome {
    let pattern = match arg_str(call, "pattern") {
        Ok(pattern) => pattern.to_string(),
        Err(outcome) => return outcome,
    };
    let base = match resolve(
        root,
        call.arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("."),
    ) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::failed(error),
    };
    let mut found: Vec<(u128, PathBuf)> = Vec::new();
    collect_matches(&base, &base, &pattern, &mut found, 0);
    found.sort_by_key(|(modified, _)| Reverse(*modified));
    let mut out = String::new();
    for (_, path) in found.iter().take(200) {
        out.push_str(&format!(
            "{}\n",
            path.strip_prefix(root).unwrap_or(path).display()
        ));
    }
    if out.is_empty() {
        out.push_str("(no matches)\n");
    }
    ToolOutcome::ok(out)
}

fn collect_matches(
    root: &Path,
    dir: &Path,
    pattern: &str,
    found: &mut Vec<(u128, PathBuf)>,
    level: u32,
) {
    if level > 12 || found.len() >= 500 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            ".git" | "target" | "node_modules" | "build" | ".gradle"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_matches(root, &path, pattern, found, level + 1);
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if glob_match(pattern, &relative) {
            let modified = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0);
            found.push((modified, path));
        }
    }
}

fn grep(root: &Path, call: &ToolCall) -> ToolOutcome {
    let pattern = match arg_str(call, "pattern") {
        Ok(pattern) => pattern.to_string(),
        Err(outcome) => return outcome,
    };
    let base = match resolve(
        root,
        call.arguments
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("."),
    ) {
        Ok(path) => path,
        Err(error) => return ToolOutcome::failed(error),
    };
    let options = SearchOptions {
        case_sensitive: call
            .arguments
            .get("case_sensitive")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        use_regex: call
            .arguments
            .get("regex")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        ..SearchOptions::default()
    };
    let mut matches = match search(&base, &pattern, &options) {
        Ok(matches) => matches,
        Err(error) => return ToolOutcome::failed(format!("search failed: {error}")),
    };
    if let Some(include) = call.arguments.get("include").and_then(|v| v.as_str()) {
        matches.retain(|hit| {
            let name = hit
                .path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            glob_match(include, &name)
        });
    }
    let mut out = String::new();
    for hit in matches.iter().take(300) {
        out.push_str(&format!(
            "{}:{}: {}\n",
            hit.path.strip_prefix(root).unwrap_or(&hit.path).display(),
            hit.line + 1,
            hit.preview.trim()
        ));
    }
    if out.is_empty() {
        out.push_str("(no matches)\n");
    }
    ToolOutcome::ok(out)
}

fn bash(root: &Path, call: &ToolCall) -> ToolOutcome {
    let command = match arg_str(call, "command") {
        Ok(command) => command,
        Err(outcome) => return outcome,
    };
    let seconds = arg_u32(call, "timeout", 120).clamp(1, 600);
    let spawned = shell(command)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return ToolOutcome::failed(format!("cannot start a shell: {error}")),
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(seconds as u64) {
                    let _ = child.kill();
                    let text = child
                        .wait_with_output()
                        .map(|output| combined(&output))
                        .unwrap_or_default();
                    return ToolOutcome::failed(format!(
                        "command timed out after {seconds}s\n{text}"
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                return ToolOutcome::failed(format!("waiting for the shell failed: {error}"))
            }
        }
    }
    match child.wait_with_output() {
        Ok(output) => {
            let text = combined(&output);
            if output.status.success() {
                ToolOutcome::ok(text)
            } else {
                ToolOutcome::failed(format!(
                    "exit {}\n{text}",
                    output.status.code().unwrap_or(-1)
                ))
            }
        }
        Err(error) => ToolOutcome::failed(format!("reading the output failed: {error}")),
    }
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    cmd
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    let mut cmd = Command::new("cmd");
    cmd.arg("/C").arg(command);
    cmd
}

fn combined(output: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    if text.is_empty() {
        text.push_str("(no output)\n");
    }
    text
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n… (truncated at {max} characters)")
}

/// Models without native tool calls can still drive the agent: they emit
/// fenced `tool` blocks, which are pulled out of the prose here.
pub fn parse_text_tool_calls(text: &str) -> (String, Vec<ToolCall>) {
    let mut calls = Vec::new();
    let mut prose = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("```tool") {
        prose.push_str(&rest[..start]);
        let after = &rest[start + "```tool".len()..];
        let Some(end) = after.find("```") else {
            prose.push_str(&rest[start..]);
            return (prose.trim().to_string(), calls);
        };
        let block = &after[..end];
        if let Ok(value) = serde_json::from_str::<Value>(block.trim()) {
            if let Some(name) = value.get("name").and_then(|name| name.as_str()) {
                let arguments = value
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Default::default()));
                calls.push(ToolCall::new(name, arguments));
            }
        }
        rest = &after[end + 3..];
    }
    prose.push_str(rest);
    (prose.trim().to_string(), calls)
}

/// Counts by extension, the cheapest useful hint about a workspace.
pub fn language_hints(root: &Path) -> String {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    collect_languages(root, 0, &mut counts);
    let mut pairs: Vec<(&str, usize)> = counts.into_iter().collect();
    pairs.sort_by_key(|(_, count)| Reverse(*count));
    pairs
        .iter()
        .take(6)
        .map(|(name, count)| format!("{name} ({count} files)"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn collect_languages(root: &Path, level: u32, counts: &mut BTreeMap<&'static str, usize>) {
    if level > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            ".git" | "target" | "node_modules" | "build" | ".gradle"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_languages(&path, level + 1, counts);
            continue;
        }
        let language = match path.extension().and_then(|ext| ext.to_str()) {
            Some("rs") => "Rust",
            Some("kt") | Some("kts") => "Kotlin",
            Some("java") => "Java",
            Some("ts") | Some("tsx") => "TypeScript",
            Some("js") | Some("mjs") => "JavaScript",
            Some("py") => "Python",
            Some("go") => "Go",
            Some("c") | Some("h") => "C",
            Some("cpp") | Some("cc") | Some("hpp") => "C++",
            Some("md") => "Markdown",
            Some("json") => "JSON",
            Some("toml") => "TOML",
            _ => continue,
        };
        *counts.entry(language).or_default() += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ascode-ai-{name}-{}", crate::message::next_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name, args)
    }

    #[test]
    fn every_tool_has_a_schema_and_a_catalog_line() {
        let schemas = tool_schema();
        assert_eq!(schemas.as_array().unwrap().len(), specs().len());
        let catalog = prompt_catalog();
        for spec in specs() {
            assert!(catalog.contains(spec.name));
        }
    }

    #[test]
    fn paths_cannot_escape_the_workspace() {
        let root = workspace("escape");
        assert!(resolve(&root, "../etc/passwd").is_err());
        assert!(resolve(&root, "/etc/passwd").is_err());
        assert!(resolve(&root, "src/main.rs").unwrap().starts_with(&root));
        assert!(resolve(&root, "./a/../b").unwrap().starts_with(&root));
        // A relative root is what the CLI passes, and it must still contain files.
        assert_eq!(
            resolve(Path::new("."), "x.txt").unwrap(),
            PathBuf::from("x.txt")
        );
        assert!(resolve(Path::new("."), "../x.txt").is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn read_numbers_lines_and_honours_the_window() {
        let root = workspace("read");
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let outcome = execute(
            &root,
            &call("read", json!({"file_path": "a.txt", "offset": 2})),
        );
        assert!(!outcome.error);
        assert_eq!(outcome.output, "     2\ttwo\n     3\tthree\n");
        let outcome = execute(&root, &call("read", json!({"file_path": "missing.txt"})));
        assert!(outcome.error);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn write_creates_parents_and_edit_requires_a_unique_match() {
        let root = workspace("write");
        let outcome = execute(
            &root,
            &call(
                "write",
                json!({"file_path": "src/lib.rs", "content": "fn a() {}\nfn b() {}\n"}),
            ),
        );
        assert!(!outcome.error, "{}", outcome.output);
        assert!(root.join("src/lib.rs").exists());
        let ambiguous = call(
            "edit",
            json!({"file_path": "src/lib.rs", "old_string": "fn ", "new_string": "pub fn "}),
        );
        let outcome = execute(&root, &ambiguous);
        assert!(outcome.error, "an ambiguous edit must not guess");
        let unique = call(
            "edit",
            json!({"file_path": "src/lib.rs", "old_string": "fn b", "new_string": "fn c"}),
        );
        let outcome = execute(&root, &unique);
        assert!(!outcome.error, "{}", outcome.output);
        assert!(std::fs::read_to_string(root.join("src/lib.rs"))
            .unwrap()
            .contains("fn c"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn ls_glob_and_grep_find_what_they_promised() {
        let root = workspace("find");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() { let needle = 1; }\n").unwrap();
        std::fs::write(root.join("README.md"), "no code here\n").unwrap();
        let listing = execute(&root, &call("ls", json!({})));
        assert!(listing.output.contains("src/"), "{}", listing.output);
        let found = execute(&root, &call("glob", json!({"pattern": "**/*.rs"})));
        assert!(found.output.contains("src/main.rs"), "{}", found.output);
        let hits = execute(&root, &call("grep", json!({"pattern": "needle"})));
        assert!(hits.output.contains("src/main.rs:1"), "{}", hits.output);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn bash_runs_commands_in_the_workspace() {
        let root = workspace("bash");
        let outcome = execute(&root, &call("bash", json!({"command": "printf hi"})));
        assert!(!outcome.error, "{}", outcome.output);
        assert_eq!(outcome.output.trim(), "hi");
        let failing = execute(&root, &call("bash", json!({"command": "exit 3"})));
        assert!(failing.error);
        assert!(failing.output.contains("exit 3"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn text_tool_calls_are_pulled_out_of_prose() {
        let text = "Let me look.\n```tool\n{\"name\": \"read\", \"arguments\": {\"file_path\": \"a.rs\"}}\n```\nDone.";
        let (prose, calls) = parse_text_tool_calls(text);
        assert_eq!(prose, "Let me look.\n\nDone.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read");
        assert_eq!(calls[0].arguments["file_path"], "a.rs");
        let (prose, calls) = parse_text_tool_calls("no tools");
        assert_eq!(prose, "no tools");
        assert!(calls.is_empty());
    }

    #[test]
    fn sensitive_tools_are_the_destructive_ones() {
        assert!(is_sensitive("bash"));
        assert!(is_sensitive("write"));
        assert!(is_sensitive("edit"));
        assert!(!is_sensitive("read"));
        assert!(!is_sensitive("grep"));
    }
}
